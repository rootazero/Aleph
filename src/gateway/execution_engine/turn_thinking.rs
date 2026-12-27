//! Resolve one turn's intent. Only explicit choices may stamp the session.
use super::{engine::ExecutionEngine, turn_mode::is_human_turn, RunRequest};
use crate::agents::thinking::{
    stored_level, ThinkLevel, THINK_LEVEL_SESSION_KEY, THINK_LEVEL_VERSION_KEY,
};
use crate::executor::ToolRegistry;
use crate::gateway::{router::SessionKey, session_store::thinking::session_level};
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;
use std::sync::Arc;

/// Live provenance travels with the worker, never with wire or durable metadata.
pub(crate) struct ThinkingOrigin {
    subject: String,
    run: String,
    session: SessionKey,
    intent: tokio::sync::OnceCell<Option<ThinkLevel>>,
}

tokio::task_local! {
    static ROOT: Option<Arc<ThinkingOrigin>>;
}

impl ThinkingOrigin {
    pub(crate) fn capture(request: &RunRequest) -> Option<Self> {
        let subject = crate::gateway::caller_identity::current_session_control_user()?;
        if subject.trim().is_empty()
            || !is_human_turn(request)
            || !request.session_key.is_interactive()
            || !matches!(
                request.metadata.get("channel_id").map(String::as_str),
                Some("" | "cli:tui" | "webchat" | "panel" | "web")
            )
        {
            return None;
        }
        Some(Self {
            subject,
            run: request.run_id.clone(),
            session: request.session_key.clone(),
            intent: tokio::sync::OnceCell::new(),
        })
    }

    pub(crate) async fn scope<F: std::future::Future>(
        origin: Option<Self>,
        future: F,
    ) -> F::Output {
        ROOT.scope(origin.map(Arc::new), future).await
    }

    fn current(request: &RunRequest) -> Option<Arc<Self>> {
        ROOT.try_with(|root| {
            let root = root.as_ref()?;
            (root.run == request.run_id
                && root.session == request.session_key
                && is_human_turn(request))
            .then(|| root.clone())
        })
        .ok()
        .flatten()
    }
}

pub(super) fn resolve_intent(
    requested: Option<ThinkLevel>,
    stored: Option<ThinkLevel>,
    interactive: bool,
    default: Option<ThinkLevel>,
) -> Option<ThinkLevel> {
    requested
        .or(stored)
        .or_else(|| interactive.then_some(default.unwrap_or(ThinkLevel::Medium)))
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    pub(super) async fn resolve_turn_think_level(
        &self,
        request: &RunRequest,
    ) -> Option<ThinkLevel> {
        if let Some(root) = ThinkingOrigin::current(request) {
            return *root
                .intent
                .get_or_init(|| self.read_thinking_intent(request, Some(&root.subject)))
                .await;
        }
        self.read_thinking_intent(request, None).await
    }

    async fn read_thinking_intent(
        &self,
        request: &RunRequest,
        subject: Option<&str>,
    ) -> Option<ThinkLevel> {
        let stored = match &self.session_manager {
            Some(store) => match store.get_metadata(&request.session_key).await {
                Ok(meta) => meta.as_ref().and_then(session_level),
                Err(e) => {
                    tracing::warn!(error=%e,"Failed to read session thinking level");
                    None
                }
            },
            None => None,
        };
        let snapshot_v2 = request.carries_run_settings()
            && request
                .metadata
                .get(THINK_LEVEL_VERSION_KEY)
                .is_some_and(|v| v == "2");
        let (requested, stored) = self
            .session_preference_from_snapshot(
                request,
                THINK_LEVEL_SESSION_KEY,
                stored,
                if snapshot_v2 {
                    |raw| stored_level(raw, Some(2))
                } else {
                    |raw| stored_level(raw, None)
                },
                |v| v.id(),
            )
            .await;
        let default =
            subject.and_then(|user| self.session_manager.as_ref()?.thinking_default(user));
        resolve_intent(requested, stored, subject.is_some(), default)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        mark_user_turn,
        tests::{gate_test_request, test_engine},
    };
    use super::*;
    use ThinkLevel::*;

    #[tokio::test]
    async fn redispatched_member_restores_the_recorded_settings_under_current_policy() {
        use super::super::tests::gate_test_agent;
        use crate::{config::types::policies::ExecTier, memory::session_memory_mode::MemoryMode};
        let temp = tempfile::tempdir().unwrap();
        let agent = gate_test_agent(&temp, "member").await;
        let mut config = crate::Config::default();
        config.policies.exec_tier = ExecTier::Full;
        let config = Arc::new(tokio::sync::RwLock::new(config));
        let engine = test_engine().with_app_config(config.clone());
        let key = SessionKey::task(
            "member",
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            "task",
        );
        let mut request = gate_test_request(&key, "new-claim");
        for (key, value) in [
            ("resume_tier_ceiling", "plan"),
            ("think_level", "max"),
            ("think_level_version", "2"),
            ("memory_mode", "off"),
        ] {
            request.metadata.insert(key.into(), value.into());
        }
        assert_eq!(engine.resolve_turn_think_level(&request).await, Some(Max));
        assert_eq!(
            engine.resolve_turn_memory_mode(&request).await,
            MemoryMode::Off
        );
        assert_eq!(
            engine.resolve_turn_permissions(&request, &agent).await.tier,
            ExecTier::Plan
        );
        config.write().await.policies.exec_tier = ExecTier::Ask;
        request
            .metadata
            .insert("resume_tier_ceiling".into(), "full".into());
        assert_eq!(
            engine.resolve_turn_permissions(&request, &agent).await.tier,
            ExecTier::Ask
        );
    }

    #[tokio::test]
    async fn recovery_reopens_dialed_model_with_max_thinking() {
        use crate::gateway::resume_coordinator::{plan_resume, resume_metadata};
        use crate::gateway::telecom::PersistedTelecomMarker;
        use crate::providers::{
            AiProvider, FailoverConfig, FailoverHealth, FailoverNode, FailoverProvider, MockError,
            MockProvider, RequestPayload, StaticDefault,
        };
        use crate::session::{
            continuity::binding::with_binding,
            events::{now_ms, RunEnvelopeSnapshot},
            reduction::reduce_recovery_run,
            store::{migrate_add_session_events, SqliteEventStore},
            InProcessActorSessionService, SessionEvent, SessionEventStore, SessionService,
        };
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            let db = rusqlite::Connection::open(dir.path().join("events.sqlite")).unwrap();
            migrate_add_session_events(&db).unwrap();
            Arc::new(SqliteEventStore::new(db))
        };
        let key = SessionKey::main("max-recovery");
        {
            let service = Arc::new(InProcessActorSessionService::new(open()));
            let _handle = service.attach(key.clone()).await.unwrap();
            let mut envelope = RunEnvelopeSnapshot::from_knobs(None, None, Some(Max), None);
            envelope.model_provider = Some("primary".into());
            envelope.model = Some("first".into());
            let seq = service
                .emit_event(
                    &key,
                    SessionEvent::RunStarted {
                        run_id: "run".into(),
                        at: now_ms(),
                        workspace_evidence: None,
                        project_root: None,
                        telecom_provenance: PersistedTelecomMarker::Ordinary,
                        envelope: Some(envelope),
                    },
                )
                .await
                .unwrap();
            let chain = FailoverProvider::new(
                Arc::new(StaticDefault::new(Arc::new(
                    MockProvider::new("unused")
                        .with_name("primary")
                        .with_error(MockError::RateLimit("HTTP 429".into())),
                ))),
                vec![FailoverNode::new(
                    "backup".into(),
                    vec!["gpt-4o".into()],
                    Arc::new(MockProvider::new("fallback").with_name("backup")),
                )],
                Default::default(),
                FailoverHealth::default(),
                FailoverConfig {
                    max_retries: 0,
                    ..Default::default()
                },
            );
            let payload = RequestPayload::new(&[])
                .with_model(Some("first".into()))
                .with_metadata(Some([("session_id".into(), key.to_string())].into()));
            let response = with_binding(
                service,
                &key,
                seq,
                "run",
                ("primary".into(), Some("first".into())),
                chain.process(payload),
            )
            .await
            .unwrap();
            assert_eq!(response.text_content(), "fallback");
        }
        let events = open().load_recovery_events(&key).await.unwrap();
        let reduction = reduce_recovery_run(&events).unwrap();
        let plan = plan_resume(
            reduction.open_run.as_ref(),
            Some(&["backup".into()].into()),
            &|_| true,
        );
        let pin = plan.model_override.unwrap();
        assert_eq!((pin.provider(), pin.model()), (Some("backup"), "gpt-4o"));
        let engine = test_engine();
        let mut request = gate_test_request(&key, "resume");
        request.metadata = resume_metadata(None, None);
        request.metadata.extend(plan.knobs);
        assert_eq!(engine.resolve_turn_think_level(&request).await, Some(Max));
        request.metadata.remove("resume");
        assert_eq!(engine.resolve_turn_think_level(&request).await, Some(High));
        request.metadata.insert("resume".into(), "true".into());
        request.metadata.remove(THINK_LEVEL_VERSION_KEY);
        assert_eq!(engine.resolve_turn_think_level(&request).await, Some(High));
    }

    #[tokio::test]
    async fn thinking_turn_origin_defaults_follow_the_verified_author_across_channels() {
        use crate::gateway::{
            agent_instance::AgentInstanceConfig,
            caller_identity::with_verified_caller_identity,
            handlers::agent::build_run_request,
            session_store::{
                file_backend::{FileSessionStore, FileSessionStoreConfig},
                thinking::{ThinkingAction, ThinkingChange},
                SessionStore,
            },
        };
        let temp = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let mut engine = test_engine();
        engine.session_manager = Some(store.clone());
        let key = SessionKey::main("thinking");
        store.get_or_create(&key).await.unwrap();
        for (actor, channel, expected) in [
            ("alice", None, Some(Medium)),
            ("bob", None, Some(Medium)),
            ("alice", Some("cli:tui"), Some(High)),
            ("alice", Some("webchat"), Some(High)),
            ("alice", Some("cron"), None),
        ] {
            let run = async {
                let payload = serde_json::json!({
                    "input": "hello", "channel": channel,
                    "metadata": {"author_user_id": "alice", "think_level_version": 2, "interactive": true}
                });
                let request = build_run_request(
                    uuid::Uuid::new_v4().to_string(),
                    &key,
                    serde_json::from_value(payload).unwrap(),
                    None,
                    None,
                    &AgentInstanceConfig::default(),
                )
                .await
                .unwrap();
                assert!(!request.metadata.contains_key("interactive"));
                let origin = ThinkingOrigin::capture(&request);
                ThinkingOrigin::scope(origin, async {
                    assert_eq!(engine.resolve_turn_think_level(&request).await, expected);
                    let snapshot = store
                        .thinking_snapshot(actor, &key, "endpoint")
                        .await
                        .unwrap();
                    assert_eq!(snapshot.session, None);
                    if actor == "alice" && channel.is_none() {
                        store
                            .save_thinking(ThinkingChange {
                                subject: actor.into(),
                                session: key.clone(),
                                model: "endpoint".into(),
                                expected_version: snapshot.version,
                                action: ThinkingAction::SaveDefault(High),
                            })
                            .await
                            .unwrap();
                        assert_eq!(
                            engine.resolve_turn_think_level(&request).await,
                            Some(Medium)
                        );
                    }
                })
                .await;
            };
            with_verified_caller_identity(
                Some("operator".into()),
                Some(actor.into()),
                true,
                None,
                Some(actor.into()),
                run,
            )
            .await;
        }
    }

    #[tokio::test]
    async fn thinking_turn_origin() {
        let engine = test_engine();
        let key = SessionKey::main("thinking");
        let mut request = gate_test_request(&key, "root");
        mark_user_turn(&mut request.metadata);
        request
            .metadata
            .insert("channel_id".into(), "cli:tui".into());
        request
            .metadata
            .insert("author_user_id".into(), "fake".into());
        request.metadata.insert("interactive".into(), "true".into());
        assert!(ThinkingOrigin::capture(&request).is_none());
        assert_eq!(engine.resolve_turn_think_level(&request).await, None);
        let origin = crate::gateway::caller_identity::with_verified_caller_identity(
            Some("operator".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async { ThinkingOrigin::capture(&request) },
        )
        .await;
        ThinkingOrigin::scope(origin, async {
            assert_eq!(ThinkingOrigin::current(&request).unwrap().subject, "alice");
            assert_eq!(
                engine.resolve_turn_think_level(&request).await,
                Some(Medium)
            );
            for key in [
                SessionKey::subagent(key.clone(), "child"),
                SessionKey::task("thinking", "cron", "job"),
                SessionKey::ephemeral("thinking"),
            ] {
                let mut other = request.clone();
                other.session_key = key;
                assert_eq!(engine.resolve_turn_think_level(&other).await, None);
            }
            for flag in ["resume", "unattended"] {
                let mut other = request.clone();
                other.metadata.insert(flag.into(), "true".into());
                assert_eq!(engine.resolve_turn_think_level(&other).await, None);
            }
            let mut nested = request.clone();
            nested.run_id = "helper".into();
            assert_eq!(engine.resolve_turn_think_level(&nested).await, None);
            request
                .metadata
                .insert(THINK_LEVEL_SESSION_KEY.into(), "off".into());
            // Re-entering the same run cannot replace its frozen choice.
            assert_eq!(
                engine.resolve_turn_think_level(&request).await,
                Some(Medium)
            );
            assert_eq!(
                engine.read_thinking_intent(&request, Some("alice")).await,
                Some(Off)
            );
        })
        .await;
        assert_eq!(resolve_intent(None, None, false, Some(High)), None);
        assert_eq!(
            resolve_intent(Some(Off), Some(Max), true, Some(High)),
            Some(Off)
        );
    }
}
