//! Resolve the saved preference separately from the concrete execution profile.
//! Admission and local commands can read/stamp a choice without making a model call.

use super::{engine::ExecutionEngine, ExecutionError, RunRequest};
use crate::capability::mode::{require_mode, route, ModeModel};
use crate::config::types::policies::{ModeChoice, SessionMode, MODE_SESSION_KEY};
use crate::executor::ToolRegistry;
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::SessionStore;
use crate::gateway::visibility::ambient_transcript_visible;
use crate::orchestrator::harness_bridge::ModeBindingGuard;
use crate::session::events::SessionEvent;
use crate::session::store::{global_session_event_store, SessionEventStore};
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;
use std::collections::HashMap;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing::warn;

const USER_TURN: &str = "mode_user_turn";
pub(super) const INHERITED_MODE: &str = "inherited_session_mode";

/// Only human ingress paths opt in. Queue serialization preserves this marker.
pub(crate) fn mark_user_turn(metadata: &mut HashMap<String, String>) {
    metadata.insert(USER_TURN.into(), "true".into());
}

fn resolve_session_mode(
    global: ModeChoice,
    requested: Option<ModeChoice>,
    stored: Option<ModeChoice>,
) -> ModeChoice {
    requested.or(stored).unwrap_or(global)
}

pub(super) struct Decision {
    pub mode: SessionMode,
    pub reason: Option<String>,
    pub binding: Option<ModeBindingGuard>,
    pub instruction: Option<String>,
}

impl Decision {
    async fn checked(mode: SessionMode, reason: Option<String>) -> Result<Self, ExecutionError> {
        Ok(Self {
            mode,
            instruction: crate::capability::mode::instruction(mode)
                .await
                .map_err(ExecutionError::Failed)?,
            reason,
            binding: None,
        })
    }
}

pub(super) fn direct_mode(
    choice: ModeChoice,
    default: SessionMode,
) -> Result<SessionMode, ExecutionError> {
    require_mode(match choice {
        ModeChoice::Auto => default,
        ModeChoice::Fixed(mode) => mode,
    })
    .map_err(ExecutionError::Failed)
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
    pub(super) async fn resolve_turn_mode(&self, request: &RunRequest) -> ModeChoice {
        if crate::teams::run_mode::is_team_session(&request.session_key) {
            return ModeChoice::Fixed(crate::teams::run_mode::TEAM_RUN_MODE);
        }
        if let Some(mode) = request
            .metadata
            .get(INHERITED_MODE)
            .and_then(|id| SessionMode::from_id(id))
        {
            return ModeChoice::Fixed(mode);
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
        resolve_session_mode(global, requested, stored)
    }

    pub(super) async fn execution_mode(
        &self,
        request: &RunRequest,
        agent: Option<&AgentInstance>,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Decision, ExecutionError> {
        let choice = self.resolve_turn_mode(request).await;
        let model = TurnModel {
            orchestrator: self.orchestrator.get().map(AsRef::as_ref),
            request,
            binding: Default::default(),
        };
        let mut decision = decide(request, choice, agent, &model, cancel, deadline).await?;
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
    request: &RunRequest,
    choice: ModeChoice,
    agent: Option<&AgentInstance>,
    model: &dyn ModeModel,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Decision, ExecutionError> {
    if cancel.is_cancelled() {
        return Err(ExecutionError::Cancelled);
    }
    if let ModeChoice::Fixed(mode) = choice {
        let reason = if request.is_resume() {
            request.metadata.get("mode_route_reason").cloned()
        } else {
            None
        };
        return Decision::checked(mode, reason).await;
    }
    if request.is_resume() {
        return Decision::checked(SessionMode::Chat, Some("legacy".into())).await;
    }
    if !request.metadata.contains_key(USER_TURN)
        || super::is_unattended(&request.metadata)
        || matches!(
            request.session_key,
            SessionKey::Subagent { .. } | SessionKey::Task { .. }
        )
    {
        return Decision::checked(SessionMode::Work, None).await;
    }
    if request.input.trim().is_empty() {
        return Decision::checked(SessionMode::Chat, Some("no_text".into())).await;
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
        route(&context, model).await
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
            mode,
            instruction,
            reason: Some("model".into()),
            binding: None,
        },
        Err(reason) => Decision::checked(SessionMode::Chat, Some(reason.into())).await?,
    };
    tracing::info!(run_id = %request.run_id, mode = decision.mode.id(), reason = decision.reason.as_deref(), elapsed_ms = start.elapsed().as_millis(), "mode route");
    Ok(decision)
}

fn latest_exchange(
    history: impl Iterator<Item = SessionEvent>,
    current: &str,
) -> (Option<String>, Option<String>) {
    let text = |s: &str| s.chars().take(768).collect::<String>();
    let mut assistant = None;
    let mut skip_current = true;
    for event in history {
        match event {
            SessionEvent::UserMessage {
                synthetic: false,
                content,
                ..
            } if !content.text.trim().is_empty() => {
                if skip_current && content.text == current {
                    skip_current = false;
                    continue;
                }
                return (Some(text(&content.text)), assistant);
            }
            SessionEvent::AssistantMessage { content, .. }
                if assistant.is_none() && !content.text.trim().is_empty() =>
            {
                assistant = Some(text(&content.text));
                skip_current = false;
            }
            _ => {}
        }
    }
    (None, assistant)
}

async fn route_context(
    request: &RunRequest,
    sessions: Option<&dyn SessionStore>,
    events: Option<&dyn SessionEventStore>,
) -> String {
    let key = &request.session_key;
    // The transcript projection loses `synthetic`. Never use it as a fallback.
    let (user, assistant, previous) = match (sessions, events) {
        (Some(sessions), Some(events))
            if ambient_transcript_visible(sessions, &key.to_key_string()).await =>
        {
            let history = events
                .recent_message_events(key, 12)
                .await
                .unwrap_or_default();
            let (user, assistant) =
                latest_exchange(history.into_iter().map(|r| r.event), &request.input);
            let previous = if user.is_some() || assistant.is_some() {
                events
                    .last_run_envelope(key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|env| SessionMode::from_id(env.session_mode.as_deref()?))
            } else {
                None
            };
            (user, assistant, previous)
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
