//! Resolve the saved preference separately from the concrete execution profile.
//! Admission and local commands can read/stamp a choice without making a model call.

use super::{engine::ExecutionEngine, ExecutionError, RunRequest};
use crate::capability::mode::{active, require_mode, ModeHost, ModeModel};
use crate::config::types::policies::session_mode::ToolPresentation;
use crate::config::types::policies::{ModeChoice, SessionMode, MODE_SESSION_KEY};
use crate::executor::ToolRegistry;
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::handoff::{desktop_key, AdmittedTurn};
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::SessionStore;
use crate::gateway::visibility::ambient_transcript_visible;
use crate::orchestrator::harness_bridge::ModeBindingGuard;
use crate::session::events::{SessionEvent, SessionEventRecord};
use crate::session::store::{global_session_event_store, SessionEventStore};
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;
use std::collections::HashMap;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const USER_TURN: &str = "mode_user_turn";
pub(super) const INHERITED_MODE: &str = "inherited_session_mode";

const DECLARED_MODE: &str = "task_execution_mode";

/// Set only at a Core-owned task handoff. Scheduling alone creates no inheritance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaskMode {
    pub declared: Option<SessionMode>,
    pub inherited: Option<SessionMode>,
}

impl TaskMode {
    pub(crate) fn is_task_reason(reason: &str) -> bool {
        matches!(reason, "declared" | "inherited" | "background")
    }

    pub(crate) fn stamp(&self, metadata: &mut HashMap<String, String>) {
        metadata.remove(USER_TURN);
        for (key, mode) in [
            (DECLARED_MODE, self.declared),
            (INHERITED_MODE, self.inherited),
        ] {
            if let Some(mode) = mode {
                metadata.insert(key.into(), mode.id().into());
            } else {
                metadata.remove(key);
            }
        }
    }

    fn resolve(self) -> (SessionMode, &'static str) {
        match (self.declared, self.inherited) {
            (Some(mode), _) => (mode, "declared"),
            (_, Some(mode)) => (mode, "inherited"),
            _ => (SessionMode::Chat, "background"),
        }
    }
}

fn concrete(request: &RunRequest, key: &str) -> Result<Option<SessionMode>, ExecutionError> {
    request
        .metadata
        .get(key)
        .map(|id| {
            SessionMode::from_id(id)
                .ok_or_else(|| ExecutionError::Failed(format!("Invalid {key}: {id}")))
        })
        .transpose()
}

/// Only human ingress paths opt in. Queue serialization preserves this marker.
pub(crate) fn mark_user_turn(metadata: &mut HashMap<String, String>) {
    metadata.insert(USER_TURN.into(), "true".into());
}

pub(crate) fn is_human_turn(request: &RunRequest) -> bool {
    request.metadata.get(USER_TURN).map(String::as_str) == Some("true")
        && !request.is_resume()
        && !super::is_unattended(&request.metadata)
        && !matches!(
            request.session_key,
            SessionKey::Subagent { .. } | SessionKey::Task { .. }
        )
}

pub(super) enum Selection {
    User(ModeChoice),
    Task(TaskMode),
    Resume(SessionMode),
}

impl Selection {
    pub(super) fn direct(self) -> Result<SessionMode, ExecutionError> {
        require_mode(match self {
            Self::User(ModeChoice::Auto) => SessionMode::Chat,
            Self::User(ModeChoice::Fixed(mode)) | Self::Resume(mode) => mode,
            Self::Task(task) => task.resolve().0,
        })
        .map_err(ExecutionError::Failed)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ResolvedMode {
    pub mode: SessionMode,
    pub reason: Option<String>,
}

impl ResolvedMode {
    pub(super) fn stamp(&self, metadata: &mut HashMap<String, String>) {
        metadata.insert(MODE_SESSION_KEY.into(), self.mode.id().into());
        if let Some(reason) = &self.reason {
            metadata.insert("mode_route_reason".into(), reason.clone());
        } else {
            metadata.remove("mode_route_reason");
        }
    }
}

pub(super) struct Decision {
    pub presentation: ToolPresentation,
    pub mode: SessionMode,
    pub reason: Option<String>,
    pub binding: Option<ModeBindingGuard>,
    pub instruction: Option<String>,
}

impl Decision {
    pub(super) fn resolved(&self) -> ResolvedMode {
        ResolvedMode {
            mode: self.mode,
            reason: self.reason.clone(),
        }
    }

    async fn checked(
        host: &ModeHost,
        mode: SessionMode,
        reason: Option<String>,
    ) -> Result<Self, ExecutionError> {
        Ok(Self {
            presentation: ToolPresentation::Profile(mode),
            mode,
            instruction: host
                .instruction(mode)
                .await
                .map_err(ExecutionError::Failed)?,
            reason,
            binding: None,
        })
    }
}

struct TurnModel<'a> {
    orchestrator: Option<&'a crate::orchestrator::Orchestrator>,
    request: &'a RunRequest,
    binding: std::sync::OnceLock<ModeBindingGuard>,
}

#[async_trait::async_trait]
impl ModeModel for TurnModel<'_> {
    async fn decide(&self, prompt: &str) -> Result<String, String> {
        self.orchestrator
            .ok_or("unavailable")?
            .decide_mode(
                &self.request.session_key,
                self.request.run_model_directive(),
                prompt,
                &self.binding,
            )
            .await
    }
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    pub(super) async fn resolve_turn_mode(
        &self,
        request: &RunRequest,
    ) -> Result<Selection, ExecutionError> {
        if request
            .metadata
            .contains_key(crate::research::runtime::CONTINUATION)
        {
            return Ok(Selection::Resume(SessionMode::Research));
        }
        if request.is_resume() {
            return Ok(Selection::Resume(
                concrete(request, MODE_SESSION_KEY)?.unwrap_or_default(),
            ));
        }
        if !is_human_turn(request) {
            return Ok(Selection::Task(TaskMode {
                declared: concrete(request, DECLARED_MODE)?,
                inherited: concrete(request, INHERITED_MODE)?,
            }));
        }
        let (requested, stored) = self
            .session_preference(
                request,
                MODE_SESSION_KEY,
                ModeChoice::from_id,
                ModeChoice::id,
            )
            .await;
        let choice = match (requested.or(stored), &self.app_config) {
            (Some(choice), _) => choice,
            (None, Some(cfg)) => cfg.read().await.policies.mode,
            (None, None) => ModeChoice::default(),
        };
        Ok(Selection::User(choice))
    }

    pub(super) async fn execution_mode(
        &self,
        request: &RunRequest,
        agent: Option<&AgentInstance>,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Decision, ExecutionError> {
        let choice = self.resolve_turn_mode(request).await?;
        let model = TurnModel {
            orchestrator: self.orchestrator.get().map(AsRef::as_ref),
            request,
            binding: Default::default(),
        };
        let mut decision =
            decide(active(), request, choice, agent, &model, cancel, deadline).await?;
        decision.binding = model.binding.into_inner();
        Ok(decision)
    }
}

async fn decide(
    host: &ModeHost,
    request: &RunRequest,
    choice: Selection,
    agent: Option<&AgentInstance>,
    model: &dyn ModeModel,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Decision, ExecutionError> {
    if cancel.is_cancelled() {
        return Err(ExecutionError::Cancelled);
    }
    match choice {
        Selection::Resume(mode) => {
            let reason = request
                .metadata
                .get("mode_route_reason")
                .cloned()
                .or_else(|| {
                    (!request.metadata.contains_key(MODE_SESSION_KEY)).then(|| "legacy".into())
                });
            let mut decision = Decision::checked(host, mode, reason).await?;
            if decision
                .reason
                .as_deref()
                .is_some_and(TaskMode::is_task_reason)
                || matches!(
                    request.session_key,
                    SessionKey::Task { .. } | SessionKey::Subagent { .. }
                )
                || super::is_unattended(&request.metadata)
            {
                decision.presentation = ToolPresentation::PreserveConfigured;
            }
            return Ok(decision);
        }
        Selection::Task(task) => {
            let (mode, source) = task.resolve();
            let mut decision = Decision::checked(host, mode, Some(source.into())).await?;
            decision.presentation = ToolPresentation::PreserveConfigured;
            return Ok(decision);
        }
        Selection::User(ModeChoice::Fixed(mode)) => {
            return Decision::checked(host, mode, None).await
        }
        Selection::User(ModeChoice::Auto) => {}
    }
    if request.input.trim().is_empty() {
        return Decision::checked(host, SessionMode::Chat, Some("no_text".into())).await;
    }

    let start = Instant::now();
    let limit = deadline.min(start + Duration::from_secs(5));
    let inference = async {
        let context = route_context(
            request,
            agent.map(AgentInstance::session_store).as_deref(),
            global_session_event_store().as_deref(),
        )
        .await;
        host.route(&context, model).await
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(ExecutionError::Cancelled),
        _ = tokio::time::sleep_until(limit) => Err("timeout"),
        result = inference => result.map_err(|e| e.code()),
    };
    if cancel.is_cancelled() {
        return Err(ExecutionError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(ExecutionError::Timeout);
    }
    let decision = match result {
        Ok((mode, instruction)) => Decision {
            presentation: ToolPresentation::Profile(mode),
            mode,
            instruction,
            reason: Some("model".into()),
            binding: None,
        },
        Err(reason) => Decision::checked(host, SessionMode::Chat, Some(reason.into())).await?,
    };
    tracing::info!(run_id = %request.run_id, mode = decision.mode.id(), reason = decision.reason.as_deref(), elapsed_ms = start.elapsed().as_millis(), "mode route");
    Ok(decision)
}

fn latest_exchange(
    history: &[SessionEventRecord],
    current_run: &str,
    admitted: Option<&AdmittedTurn>,
) -> (Option<String>, Option<String>, Option<SessionMode>) {
    let text = |s: &str| s.chars().take(768).collect::<String>();
    // Newest first. The seed precedes RunStarted, its replies follow it.
    // A later run (including a resume) may reuse the same turn ID.
    let mut end = 0;
    for (index, record) in history.iter().enumerate() {
        let SessionEvent::RunStarted {
            run_id, envelope, ..
        } = &record.event
        else {
            continue;
        };
        let replies = &history[end..index];
        end = index + 1;
        let Some(envelope) = envelope.as_ref().filter(|_| run_id != current_run) else {
            continue;
        };
        let Some(id) = envelope.human_turn_id else {
            continue;
        };
        match (admitted, envelope.handoff.as_ref()) {
            (Some(turn), Some(proof))
                if proof.input == crate::session::events::HandoffInput::Human
                    && proof.seed_turn_id == Some(id)
                    && proof.owner_user_id == turn.owner_user_id
                    && proof.agent_id == turn.binding.agent_id
                    && proof.revision == turn.binding.revision => {}
            (None, None) => {}
            _ => return (None, None, None),
        }
        let question = history[end..].iter().find_map(|row| match &row.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                content,
                author_user_id,
                ..
            } if *turn_id == id
                && !content.text.trim().is_empty()
                && admitted.is_none_or(|turn| {
                    author_user_id
                        .as_ref()
                        .is_none_or(|user| user == &turn.owner_user_id)
                }) =>
            {
                Some(text(&content.text))
            }
            _ => None,
        });
        if question.is_none() {
            continue;
        }
        let answer = replies.iter().find_map(|row| match &row.event {
            SessionEvent::AssistantMessage {
                turn_id, content, ..
            } if *turn_id == id && !content.text.trim().is_empty() => Some(text(&content.text)),
            _ => None,
        });
        return (
            question,
            answer,
            envelope
                .session_mode
                .as_deref()
                .and_then(SessionMode::from_id),
        );
    }
    (None, None, None)
}

async fn route_context(
    request: &RunRequest,
    sessions: Option<&dyn SessionStore>,
    events: Option<&dyn SessionEventStore>,
) -> String {
    let key = &request.session_key;
    // The transcript projection loses turn provenance. Never use it as a fallback.
    let (user, assistant, previous) = match (sessions, events) {
        (Some(sessions), Some(events))
            if ambient_transcript_visible(sessions, &key.to_key_string()).await =>
        {
            let history = events
                .recent_routing_events(key, 12)
                .await
                .unwrap_or_default();
            if desktop_key(key) {
                match AdmittedTurn::capture(&request.run_id, key) {
                    Some(turn) if turn.revalidate(None).await.is_ok() => {
                        latest_exchange(&history, &request.run_id, Some(&turn))
                    }
                    _ => (None, None, None),
                }
            } else {
                latest_exchange(&history, &request.run_id, None)
            }
        }
        _ => (None, None, None),
    };
    let attachments: Vec<_> = request
        .attachments
        .iter()
        .take(8)
        .map(|file| match file.mime_type.split('/').next() {
            Some("image") => "image",
            Some("video") => "video",
            Some("audio") => "audio",
            _ => "file",
        })
        .collect();
    serde_json::json!({"current": request.input.chars().take(3072).collect::<String>(),
        "attachments": attachments, "previous_mode": previous.map(SessionMode::id),
        "previous_user": user, "previous_answer": assistant})
    .to_string()
}

#[cfg(test)]
#[tokio::test]
async fn handoff_auto_sends_only_verified_same_binding_human_text() {
    use crate::gateway::handoff::{AdmittedTurn, HandoffFixture};
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::session::events::{HandoffInput, MessageContent, RunEnvelopeSnapshot, TurnId};
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};
    let (fixture, turn) = HandoffFixture::switched().await;
    let sessions = fixture.agents.get("second").await.unwrap().session_store();
    let mut request = super::tests::gate_test_request(&fixture.key, "current");
    request.input = "continue".into();
    mark_user_turn(&mut request.metadata);
    for (input, foreign, visible) in [
        (HandoffInput::Human, true, false),
        (HandoffInput::FastCommand, false, false),
        (HandoffInput::Unverified, false, false),
        (HandoffInput::Human, false, true),
    ] {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let events = SqliteEventStore::new(conn);
        let id = TurnId::new_v4();
        let mut proof = turn.run_handoff();
        proof.seed_turn_id = Some(id);
        proof.input = input;
        if foreign {
            proof.agent_id = "main".into();
            proof.revision = 0;
        }
        let text = |s: &str| MessageContent {
            text: s.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        };
        let [_, user] = SessionEvent::user_turn(id, text("prior-arguments"), None, 1);
        let start = SessionEvent::RunStarted {
            run_id: "prior".into(),
            at: 1,
            workspace_evidence: None,
            project_root: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            envelope: Some(RunEnvelopeSnapshot {
                handoff: Some(proof),
                human_turn_id: Some(id),
                ..Default::default()
            }),
        };
        let answer = SessionEvent::AssistantMessage {
            turn_id: id,
            at: 1,
            usage: None,
            model: None,
            model_provider: None,
            model_generation: None,
            content: text("prior-output"),
        };
        for (seq, event) in (1..).zip([user, start, answer]) {
            events.append(&fixture.key, seq, &event, 1).await.unwrap();
        }
        let payload = || {
            AdmittedTurn::scope(
                Some(turn.clone()),
                request.run_id.clone(),
                with_scope(
                    Some(ScopeAttribution::personal("alice")),
                    route_context(&request, Some(sessions.as_ref()), Some(&events)),
                ),
            )
        };
        let current = payload().await;
        assert!(current.contains("continue"));
        assert_eq!(current.contains("prior-arguments"), visible);
        assert_eq!(current.contains("prior-output"), visible);
        if visible {
            fixture.agents.remove("second").await.unwrap();
            let revoked = payload().await;
            assert!(revoked.contains("continue"));
            assert!(!revoked.contains("prior-"));
        }
    }
}

#[cfg(test)]
mod tests;
