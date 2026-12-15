//! Resolve one turn's intent. Only explicit choices may stamp the session.
use super::{engine::ExecutionEngine, turn_mode::is_human_turn, RunRequest};
use crate::agents::thinking::{stored_level, ThinkLevel, THINK_LEVEL_SESSION_KEY};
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
        let (requested, stored) = self
            .session_preference_from_snapshot(
                request,
                THINK_LEVEL_SESSION_KEY,
                stored,
                |raw| stored_level(raw, None),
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
