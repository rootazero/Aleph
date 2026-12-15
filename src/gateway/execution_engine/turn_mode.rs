//! Resolve the saved preference separately from the concrete execution profile.
//! Admission and local commands can read/stamp a choice without making a model call.

use super::{engine::ExecutionEngine, ExecutionError, RunRequest};
use crate::capability::mode::{active, require_mode, ModeHost, ModeModel};
use crate::config::types::policies::session_mode::ToolPresentation;
use crate::config::types::policies::{ModeChoice, SessionMode, MODE_SESSION_KEY};
use crate::executor::ToolRegistry;
use crate::gateway::agent_instance::AgentInstance;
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
use tracing::warn;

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

pub(super) fn is_human_turn(request: &RunRequest) -> bool {
    request.metadata.get(USER_TURN).map(String::as_str) == Some("true")
        && !request.is_resume()
        && !super::is_unattended(&request.metadata)
        && !matches!(
            request.session_key,
            SessionKey::Subagent { .. } | SessionKey::Task { .. }
        )
}

fn resolve_session_mode(
    global: ModeChoice,
    requested: Option<ModeChoice>,
    stored: Option<ModeChoice>,
) -> ModeChoice {
    requested.or(stored).unwrap_or(global)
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
        let requested = request
            .metadata
            .get(MODE_SESSION_KEY)
            .and_then(|id| ModeChoice::from_id(id));
        let stored = self.session_mode(&request.session_key).await;
        if let Some(mode) = super::knob_to_stamp(requested, stored, request.is_resume()) {
            self.persist_session_mode(&request.session_key, mode).await;
        }
        let global = match &self.app_config {
            Some(cfg) => cfg.read().await.policies.mode,
            None => ModeChoice::default(),
        };
        Ok(Selection::User(resolve_session_mode(
            global, requested, stored,
        )))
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

    async fn session_mode(
        &self,
        session_key: &crate::gateway::router::SessionKey,
    ) -> Option<ModeChoice> {
        let store = self.session_manager.as_ref()?;
        let meta = match store.get_metadata(session_key).await {
            Ok(meta) => meta?,
            Err(e) => {
                warn!(error = %e, "Failed to read session metadata — session mode skipped");
                return None;
            }
        };
        let raw = meta
            .identity_meta?
            .custom
            .get(MODE_SESSION_KEY)?
            .as_str()?
            .to_string();
        match ModeChoice::from_id(&raw) {
            Some(mode) => Some(mode),
            None => {
                warn!(
                    value = %raw,
                    "Unknown session mode — turn falls back to the global default"
                );
                None
            }
        }
    }

    /// Stamp a request-carried mode onto the session. Best-effort: a store
    /// failure must not fail the run — the mode for THIS turn is already
    /// resolved and will partition the surface either way.
    async fn persist_session_mode(
        &self,
        session_key: &crate::gateway::router::SessionKey,
        mode: ModeChoice,
    ) {
        use crate::gateway::session_store::types::SessionPatch;

        let Some(store) = self.session_manager.as_ref() else {
            return;
        };
        let patch = SessionPatch {
            metadata: Some(serde_json::json!({ MODE_SESSION_KEY: mode.id() })),
            ..Default::default()
        };
        if let Err(e) = store.patch_session(session_key, &patch).await {
            warn!(error = %e, mode = mode.id(), "Failed to persist session mode");
        }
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
        let question = history[end..].iter().find_map(|row| match &row.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                content,
                ..
            } if *turn_id == id && !content.text.trim().is_empty() => Some(text(&content.text)),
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
            latest_exchange(&history, &request.run_id)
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
mod tests;
