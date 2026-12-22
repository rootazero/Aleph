use super::super::tests::{gate_test_request, test_engine};
use super::*;
use crate::gateway::router::SessionKey;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Model(&'static str, AtomicUsize);

#[async_trait::async_trait]
impl ModeModel for Model {
    async fn decide(&self, _: &str) -> Result<String, String> {
        self.1.fetch_add(1, Ordering::Relaxed);
        if self.0 == "stall" {
            std::future::pending::<()>().await;
        }
        Ok(self.0.into())
    }
}

fn human() -> RunRequest {
    let mut request = gate_test_request(&SessionKey::main("main"), "personal");
    request.input = "继续".into();
    mark_user_turn(&mut request.metadata);
    request
}

async fn run(
    request: &RunRequest,
    model: &Model,
    cancel: &CancellationToken,
) -> Result<Decision, ExecutionError> {
    let choice = test_engine().resolve_turn_mode(request).await?;
    decide(
        crate::capability::mode::active(),
        request,
        choice,
        None,
        model,
        cancel,
        Instant::now() + Duration::from_secs(10),
    )
    .await
}

#[tokio::test]
async fn required_profile_unavailable() {
    let host = ModeHost::new();
    let model = Model("code", AtomicUsize::new(0));
    let mut request = human();
    request.input.clear();
    let research = SessionMode::Research;
    for mode in [
        SessionMode::Code,
        SessionMode::Chat,
        research,
        SessionMode::Trade,
    ] {
        assert!(host.remove_mode(mode).unwrap());
    }
    for choice in [
        Selection::User(ModeChoice::Fixed(SessionMode::Code)),
        Selection::User(ModeChoice::Fixed(research)),
        Selection::Task(TaskMode {
            declared: Some(SessionMode::Code),
            inherited: None,
        }),
        Selection::Task(TaskMode {
            declared: None,
            inherited: Some(SessionMode::Code),
        }),
        Selection::Resume(SessionMode::Code),
        Selection::Resume(research),
        Selection::Resume(SessionMode::Trade),
        Selection::User(ModeChoice::Fixed(SessionMode::Trade)),
        Selection::Task(TaskMode::default()),
        Selection::User(ModeChoice::Auto),
    ] {
        let result = decide(
            &host,
            &request,
            choice,
            None,
            &model,
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(1),
        )
        .await;
        assert!(matches!(result, Err(ExecutionError::Failed(message)) if !message.is_empty()));
    }
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn preference_precedence_and_best_effort_storage() {
    use crate::gateway::session_store::file_backend::{
        meta::failpoint, session_dir_for, FileSessionStore, FileSessionStoreConfig,
    };
    use crate::scope::{with_scope, ScopeAttribution};
    use std::sync::Arc;
    use ModeChoice::{Auto, Fixed};

    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().to_owned(),
            ..Default::default()
        })
        .unwrap(),
    );
    let mut engine = test_engine();
    engine.session_manager = Some(store.clone());
    let config = Arc::new(tokio::sync::RwLock::new(crate::Config::default()));
    config.write().await.policies.mode = Fixed(SessionMode::Chat);
    engine.app_config = Some(config.clone());
    let request = human();
    let key = request.session_key.clone();
    with_scope(
        Some(ScopeAttribution::personal("alice")),
        store.get_or_create(&key),
    )
    .await
    .unwrap();
    let path = session_dir_for(temp.path(), &key.to_key_string()).join("metadata.json");
    let pick = async |request: &RunRequest| {
        let Selection::User(choice) = engine.resolve_turn_mode(request).await.unwrap() else {
            panic!("expected a user preference")
        };
        choice
    };
    assert_eq!(pick(&request).await, Fixed(SessionMode::Chat));
    let implicit = request;
    let mut work = human();
    work.metadata.insert(MODE_SESSION_KEY.into(), "work".into());
    let mut auto = human();
    auto.metadata.insert(MODE_SESSION_KEY.into(), "auto".into());
    let lock = config.write().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(pick(&work).await, Fixed(SessionMode::Work));
        assert_eq!(pick(&implicit).await, Fixed(SessionMode::Work));
        failpoint::fail_next_write(&path);
        // Replaying an envelope or selecting the same value must leave the failure armed.
        let mut replay = human();
        replay.metadata.insert("resume".into(), "true".into());
        replay
            .metadata
            .insert(MODE_SESSION_KEY.into(), "design".into());
        assert!(matches!(
            engine.resolve_turn_mode(&replay).await,
            Ok(Selection::Resume(SessionMode::Design))
        ));
        assert_eq!(pick(&work).await, Fixed(SessionMode::Work));
        assert_eq!(pick(&auto).await, Auto);
        assert_eq!(pick(&implicit).await, Fixed(SessionMode::Work));
        assert_eq!(pick(&auto).await, Auto);
        assert_eq!(pick(&implicit).await, Auto);
        let mut trade = human();
        trade
            .metadata
            .insert(MODE_SESSION_KEY.into(), "trade".into());
        assert_eq!(pick(&trade).await, Fixed(SessionMode::Trade));
        assert_eq!(pick(&implicit).await, Fixed(SessionMode::Trade));
    })
    .await
    .expect("an explicit or stored choice does not wait for global settings");
    drop(lock);
    for bad in [serde_json::json!(false), serde_json::json!("unknown")] {
        let patch = crate::gateway::session_store::types::SessionPatch {
            metadata: Some(serde_json::json!({ MODE_SESSION_KEY: bad })),
            ..Default::default()
        };
        assert!(store.patch_session(&key, &patch).await.unwrap());
        assert_eq!(pick(&implicit).await, Fixed(SessionMode::Chat));
    }
    std::fs::write(path, b"{").unwrap();
    assert!(store.get_metadata(&key).await.is_err());
    assert_eq!(pick(&implicit).await, Fixed(SessionMode::Chat));
    assert_eq!(pick(&auto).await, Auto);
}

#[tokio::test]
async fn unattended_resume_keeps_code_without_widening_presentation() {
    let mut request = human();
    request.metadata.insert("resume".into(), "true".into());
    request
        .metadata
        .insert(super::super::UNATTENDED_KEY.into(), "true".into());
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "code".into());
    let model = Model("work", AtomicUsize::new(0));
    let decision = run(&request, &model, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(decision.mode, SessionMode::Code);
    assert_eq!(decision.presentation, ToolPresentation::PreserveConfigured);
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn mode_route_only_for_new_human_turns() {
    let model = Model("design", AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let mut request = human();
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Design
    );
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "work".into());
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Work
    );
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "code".into());
    request.metadata.insert("resume".into(), "true".into());
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Code
    );
    request.metadata.remove(MODE_SESSION_KEY);
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Chat
    );
    let mut background = human();
    background.metadata.clear();
    let decision = run(&background, &model, &cancel).await.unwrap();
    assert_eq!(decision.mode, SessionMode::Chat);
    assert_eq!(decision.presentation, ToolPresentation::PreserveConfigured);
    for task in [
        crate::teams::run_mode::TEAM_CHAT_TASK_TYPE,
        crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
    ] {
        let mut team = human();
        team.session_key = SessionKey::task("main", task, "task-1");
        for choice in ["work", "research", "trade"] {
            team.metadata.insert(MODE_SESSION_KEY.into(), choice.into());
            assert_eq!(
                run(&team, &model, &cancel).await.unwrap().mode,
                SessionMode::Chat
            );
        }
    }
    background
        .metadata
        .insert(INHERITED_MODE.into(), "design".into());
    assert_eq!(
        run(&background, &model, &cancel).await.unwrap().mode,
        SessionMode::Design
    );
    TaskMode {
        declared: Some(SessionMode::Work),
        inherited: Some(SessionMode::Code),
    }
    .stamp(&mut background.metadata);
    let task = run(&background, &model, &cancel).await.unwrap();
    assert_eq!(task.mode, SessionMode::Work);
    assert_eq!(task.reason.as_deref(), Some("declared"));
    assert_eq!(model.1.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn continuing_research_does_not_stamp_or_reclassify_the_session() {
    let mut request = human();
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "auto".into());
    request.metadata.insert(
        crate::research::runtime::CONTINUATION.into(),
        "ticket".into(),
    );
    assert!(matches!(
        test_engine().resolve_turn_mode(&request).await.unwrap(),
        Selection::Resume(SessionMode::Research)
    ));
}

#[tokio::test]
async fn research_task_preserves_grants_and_resumes_without_routing() {
    let research = SessionMode::Research;
    let model = Model("chat", AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    for (declared, inherited, reason) in [
        (Some(research), Some(SessionMode::Code), "declared"),
        (None, Some(research), "inherited"),
    ] {
        let mut request = human();
        TaskMode {
            declared,
            inherited,
        }
        .stamp(&mut request.metadata);
        let task = run(&request, &model, &cancel).await.unwrap();
        assert_eq!(task.mode, research);
        assert_eq!(task.reason.as_deref(), Some(reason));
        assert_eq!(task.presentation, ToolPresentation::PreserveConfigured);
        task.resolved().stamp(&mut request.metadata);
        request.metadata.insert("resume".into(), "true".into());
        request.metadata.insert(DECLARED_MODE.into(), "work".into());
        let resumed = run(&request, &model, &cancel).await.unwrap();
        assert_eq!(resumed.mode, research);
        assert_eq!(resumed.presentation, ToolPresentation::PreserveConfigured);
    }
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn steering_rescue_keeps_the_resolved_profile_without_reclassifying() {
    for (choice, selected, calls) in [
        (None, "code", 1),
        (Some("auto"), "design", 1),
        (Some("auto"), "research", 1),
        (Some("research"), "research", 0),
        (Some("work"), "work", 0),
    ] {
        let mut request = human();
        if let Some(id) = choice {
            request.metadata.insert(MODE_SESSION_KEY.into(), id.into());
        }
        let model = Model(selected, AtomicUsize::new(0));
        let cancel = CancellationToken::new();
        let decision = run(&request, &model, &cancel).await.unwrap();
        request.metadata.insert("resume".into(), "true".into());
        decision.resolved().stamp(&mut request.metadata);
        let rescued = run(&request, &model, &cancel).await.unwrap();
        assert_eq!(rescued.mode.id(), selected);
        assert_eq!(rescued.reason, decision.reason);
        assert_eq!(model.1.load(Ordering::Relaxed), calls);
    }
}

#[tokio::test]
async fn resume_does_not_read_new_declaration() {
    let mut request = human();
    request.metadata.insert("resume".into(), "true".into());
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "code".into());
    request
        .metadata
        .insert(INHERITED_MODE.into(), "work".into());
    request
        .metadata
        .insert("task_execution_mode".into(), "design".into());
    let model = Model("work", AtomicUsize::new(0));
    assert_eq!(
        run(&request, &model, &CancellationToken::new())
            .await
            .unwrap()
            .mode,
        SessionMode::Code
    );
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn mode_route_failure_is_visible_and_cancel_is_terminal() {
    let request = human();
    let cancel = CancellationToken::new();
    for output in ["auto", "work and code", "stall"] {
        let model = Model(output, AtomicUsize::new(0));
        let decision = run(&request, &model, &cancel).await.unwrap();
        assert_eq!(decision.mode, SessionMode::Chat);
        assert_eq!(
            decision.reason.as_deref(),
            Some(if output == "stall" {
                "timeout"
            } else {
                "invalid_output"
            })
        );
        assert_eq!(model.1.load(Ordering::Relaxed), 1);
    }
    cancel.cancel();
    let model = Model("work", AtomicUsize::new(0));
    assert!(matches!(
        run(&request, &model, &cancel).await,
        Err(ExecutionError::Cancelled)
    ));
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn cancellation_then_deadline_win_when_the_model_is_also_ready() {
    struct Held {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl ModeModel for Held {
        async fn decide(&self, _: &str) -> Result<String, String> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok("work".into())
        }
    }
    for (millis, stop) in [(4900, false), (5000, false), (5000, true)] {
        let request = human();
        let choice = test_engine().resolve_turn_mode(&request).await.unwrap();
        let model = Held {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        };
        let cancel = CancellationToken::new();
        let route = decide(
            crate::capability::mode::active(),
            &request,
            choice,
            None,
            &model,
            &cancel,
            Instant::now() + Duration::from_secs(10),
        );
        tokio::pin!(route);
        tokio::select! {
            _ = model.entered.notified() => {},
            _ = &mut route => panic!("route exited before model entry"),
        }
        // Keep the route unpolled until all competing events are ready.
        tokio::time::advance(Duration::from_millis(millis)).await;
        model.release.notify_one();
        if stop {
            cancel.cancel();
            assert!(matches!(route.await, Err(ExecutionError::Cancelled)));
        } else {
            let decision = route.await.unwrap();
            let expected = if millis < 5000 {
                (SessionMode::Work, Some("model"))
            } else {
                (SessionMode::Chat, Some("timeout"))
            };
            assert_eq!((decision.mode, decision.reason.as_deref()), expected);
        }
    }
}

#[test]
fn mode_route_continuation_cannot_inherit_human_provenance() {
    let request = human();
    assert!(is_human_turn(&request));
    let continuation = super::super::execute::continuation_request(
        &request.session_key,
        "machine checks".into(),
        request.metadata,
        None,
        None,
    );
    assert!(!is_human_turn(&continuation));
}

#[tokio::test]
async fn mode_route_context_is_visible_bounded_text() {
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::gateway::session_store::types::MessageRecord;
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::session::events::{MessageContent, ToolOutput, TurnId};
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};

    let mut request = human();
    request.input = "新".repeat(10000);
    let key = &request.session_key;
    let temp = tempfile::tempdir().unwrap();
    let sessions = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: temp.path().to_path_buf(),
        ..Default::default()
    })
    .unwrap();
    let owner = || Some(ScopeAttribution::personal("alice"));
    with_scope(owner(), sessions.get_or_create(key))
        .await
        .unwrap();
    sessions
        .append_message(
            key,
            MessageRecord {
                id: "legacy".into(),
                role: "user".into(),
                content: "secret projection".into(),
                timestamp: 1,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            },
        )
        .await
        .unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let events = SqliteEventStore::new(conn);
    let turn_id = TurnId::new_v4();
    let text = |body: &str| MessageContent {
        text: body.into(),
        blocks: vec![],
        thinking: None,
        thinking_signature: None,
    };
    let user = |turn_id, body: &str| {
        let [_, message] = SessionEvent::user_turn(turn_id, text(body), None, 1);
        message
    };
    let answer = |turn_id, body: &str| SessionEvent::AssistantMessage {
        turn_id,
        at: 1,
        usage: None,
        model: None,
        model_provider: None,
        model_generation: None,
        content: MessageContent {
            blocks: vec![serde_json::json!({"type":"tool_use", "input":"secret arguments"})],
            thinking: Some("secret reasoning".into()),
            ..text(body)
        },
    };
    let started = |id: &str, human_turn_id, mode: &str| SessionEvent::RunStarted {
        run_id: id.into(),
        at: 1,
        workspace_evidence: None,
        project_root: None,
        telecom_provenance:
            crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        envelope: Some(crate::session::events::RunEnvelopeSnapshot {
            human_turn_id,
            session_mode: Some(mode.into()),
            ..Default::default()
        }),
    };
    let background = TurnId::new_v4();
    let rows = [
        user(turn_id, "last"),
        started("previous", Some(turn_id), "design"),
        SessionEvent::synthetic_user(turn_id, "secret nudge".into()),
        SessionEvent::ToolResult {
            turn_id,
            call_id: "call".into(),
            at: 1,
            output: ToolOutput {
                value: "secret result".into(),
                metadata: Default::default(),
            },
        },
        SessionEvent::SystemMessage {
            turn_id,
            content: "secret instructions".into(),
            at: 1,
        },
        answer(turn_id, &"答".repeat(2000)),
        answer(turn_id, ""),
        answer(TurnId::new_v4(), "secret unrelated reply"),
        // Goal continuations are non-synthetic and seed before RunStarted.
        user(background, "secret machine checks"),
        started("automatic", None, "work"),
        answer(background, "secret automatic answer"),
        // A later unmarked run may also reuse the prior turn ID.
        answer(turn_id, "secret later answer"),
        SessionEvent::synthetic_user(turn_id, "secret reminder".into()),
        user(turn_id, "secret retired"),
    ];
    for (seq, event) in (1..).zip(&rows) {
        events.append(key, seq, event, 1).await.unwrap();
    }
    events.retire_record(key, rows.len() as u64).await.unwrap();
    events
        .append(
            &SessionKey::main("other"),
            100,
            &user(turn_id, "secret foreign"),
            1,
        )
        .await
        .unwrap();
    let tail = events.recent_routing_events(key, 2).await.unwrap();
    assert_eq!(tail.len(), 2);
    assert!(matches!(
        tail[0].event,
        SessionEvent::UserMessage {
            synthetic: true,
            ..
        }
    ));
    assert_eq!(tail[1].seq, rows.len() as u64 - 2);
    let context = route_context(&request, Some(&sessions), Some(&events));
    let value = with_scope(owner(), context).await;
    assert!(!value.contains("secret"));
    let data: serde_json::Value = serde_json::from_str(&value).unwrap();
    assert_eq!(data["previous_mode"], "design");
    assert_eq!(data["previous_user"], "last");
    assert_eq!(data["previous_answer"], "答".repeat(768));
    assert_eq!(data["current"], "新".repeat(3072));

    let no_memory = route_context(&request, None, Some(&events)).await;
    let empty: serde_json::Value = serde_json::from_str(&no_memory).unwrap();
    for field in ["previous_mode", "previous_user", "previous_answer"] {
        assert!(empty[field].is_null());
    }
    let foreign = with_scope(
        Some(ScopeAttribution::personal("bob")),
        route_context(&request, Some(&sessions), Some(&events)),
    )
    .await;
    assert_eq!(foreign, no_memory);
    assert_eq!(
        with_scope(owner(), route_context(&request, Some(&sessions), None)).await,
        no_memory
    );
    // The older question is now hidden. The remaining legacy-shaped envelope
    // has a mode and a non-synthetic input but cannot establish human origin.
    events.retire_record(key, 1).await.unwrap();
    assert_eq!(
        with_scope(
            owner(),
            route_context(&request, Some(&sessions), Some(&events))
        )
        .await,
        no_memory
    );
    let next = TurnId::new_v4();
    for (seq, event) in (1..).zip([
        user(next, "next"),
        started("next", Some(next), "chat"),
        answer(next, "visible"),
    ]) {
        events
            .append(key, rows.len() as u64 + seq, &event, 1)
            .await
            .unwrap();
    }
    for seq in 1..=12 {
        events
            .append(
                key,
                rows.len() as u64 + 3 + seq,
                &SessionEvent::synthetic_user(turn_id, "secret".into()),
                1,
            )
            .await
            .unwrap();
    }
    assert_eq!(
        with_scope(
            owner(),
            route_context(&request, Some(&sessions), Some(&events))
        )
        .await,
        no_memory
    );
}

#[tokio::test]
async fn task_mode_keeps_precedence() {
    use SessionMode::{Chat, Trade, Work};
    let model = Model("trade", AtomicUsize::new(0));
    for (declared, inherited, expected) in [
        (Some(Trade), Some(Work), Trade),
        (Some(Work), Some(Trade), Work),
        (None, Some(Trade), Trade),
        (None, None, Chat),
    ] {
        let mut request = human();
        request.session_key = SessionKey::task(
            "main",
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            "task-1",
        );
        request
            .metadata
            .insert(MODE_SESSION_KEY.into(), "code".into());
        TaskMode {
            declared,
            inherited,
        }
        .stamp(&mut request.metadata);
        let decision = run(&request, &model, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(decision.mode, expected);
        assert_eq!(decision.presentation, ToolPresentation::PreserveConfigured);
    }
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}
