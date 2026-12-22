//! Observation of the managed Bash registry for session wakeups.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::builtin_tools::process_registry::{process_registry, ProcessObservation};
use crate::routing::session_key::SessionKey;

use super::wakeups::WakeReason;

tokio::task_local! {
    static OWNED_LAUNCH: u64;
}

/// Bind a reserved native shell slot before its driver can launch a child.
pub(crate) async fn bind_owned_process(
    id: u64,
    prompt: String,
    idle_ms: Option<u64>,
) -> Result<(), String> {
    use aleph_protocol::loop_wakeups::{LoopAction, LoopOperation, LoopTrigger};
    let operation = LoopOperation {
        action: LoopAction::Start,
        interval: None,
        trigger: Some(LoopTrigger::Process { id, idle_ms }),
        prompt: Some(prompt),
        max_iterations: None,
        timeout_minutes: None,
        token_budget: None,
        next_wake: None,
        session: None,
    };
    let (success, message) = OWNED_LAUNCH
        .scope(id, super::control::invoke_tool(operation))
        .await?
        .outcome();
    if success {
        Ok(())
    } else {
        Err(message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProcessWatch {
    subscription: Uuid,
    pub(super) id: u64,
    idle_ms: Option<u64>,
    idle_reported_at: Option<u64>,
    #[serde(default)]
    owned: bool,
    pub(super) terminal: bool,
    pub(super) status: String,
}

// Shell reservations and session tasks belong to the execution key, not the stable chat.
pub(super) fn tool_session_key<'a>(
    session: &'a SessionKey,
    binding: Option<&aleph_protocol::chat_handoff::AgentBinding>,
) -> std::borrow::Cow<'a, SessionKey> {
    let mut owner = std::borrow::Cow::Borrowed(session);
    if let Some(binding) = binding.filter(|binding| binding.agent_id != session.agent_id()) {
        if let SessionKey::Main { agent_id, .. } = owner.to_mut() {
            agent_id.clone_from(&binding.agent_id);
        }
    }
    owner
}

impl ProcessWatch {
    pub(super) fn attach(
        session: &SessionKey,
        id: u64,
        idle_ms: Option<u64>,
    ) -> Result<Self, String> {
        if idle_ms.is_some_and(|ms| !(1_000..=86_400_000).contains(&ms)) {
            return Err("Process inactivity must be between 1 second and 24 hours".into());
        }
        let initial = process_registry()
            .observe_owned(id, session)
            .ok_or_else(|| "Background process is unavailable in this session".to_owned())?;
        let mut watch = Self {
            subscription: Uuid::new_v4(),
            id,
            idle_ms,
            idle_reported_at: None,
            owned: OWNED_LAUNCH
                .try_with(|reserved| *reserved == id)
                .unwrap_or_default(),
            terminal: false,
            status: "running".into(),
        };
        if !matches!(initial, ProcessObservation::Running { .. }) {
            watch.sample(initial, Instant::now());
        }
        Ok(watch)
    }

    pub(crate) fn owned_pending(&self) -> bool {
        self.owned && !self.terminal
    }

    pub(super) fn cancel_owned(&self, session: &SessionKey) {
        if self.owned_pending() {
            let owner = crate::builtin_tools::process_registry::encode_session_label(session);
            process_registry().kill(self.id, Some(&owner));
        }
    }

    pub(super) fn snapshot(&self, session: &SessionKey) -> ProcessObservation {
        process_registry()
            .observe_owned(self.id, session)
            .unwrap_or(ProcessObservation::Interrupted)
    }

    pub(super) fn sample(
        &mut self,
        observation: ProcessObservation,
        now: Instant,
    ) -> Option<WakeReason> {
        if self.terminal {
            return None;
        }
        let status = match observation {
            ProcessObservation::Running {
                activity,
                last_output_or_start,
            } => {
                if self.idle_reported_at == Some(activity) {
                    return None;
                }
                self.status = "running".into();
                let interval = Duration::from_millis(self.idle_ms?);
                if now.saturating_duration_since(last_output_or_start) < interval {
                    return None;
                }
                self.idle_reported_at = Some(activity);
                self.status = "idle".into();
                return Some(WakeReason::ProcessObserved {
                    process_id: self.id,
                    status: self.status.clone(),
                });
            }
            ProcessObservation::Succeeded => "succeeded",
            ProcessObservation::Failed => "failed",
            ProcessObservation::Cancelled => "cancelled",
            ProcessObservation::Interrupted => "interrupted",
        };
        self.terminal = true;
        self.status = status.into();
        Some(WakeReason::ProcessObserved {
            process_id: self.id,
            status: self.status.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_session_key_tracks_the_execution_agent_without_changing_the_chat() {
        let id = "123456789abcdef0123456789abcdef0";
        let session = SessionKey::desktop_chat("main", id);
        let binding = aleph_protocol::chat_handoff::AgentBinding {
            agent_id: "second".into(),
            revision: 1,
            blocked: None,
        };
        assert_eq!(
            *tool_session_key(&session, Some(&binding)),
            SessionKey::desktop_chat("second", id)
        );
        assert_eq!(
            *tool_session_key(&session, None),
            SessionKey::desktop_chat("main", id)
        );
    }

    #[test]
    fn idle_reports_once_per_monotonic_output_episode() {
        let mut watch = ProcessWatch {
            subscription: Uuid::new_v4(),
            id: 7,
            idle_ms: Some(1000),
            idle_reported_at: None,
            owned: false,
            terminal: false,
            status: "running".into(),
        };
        let start = Instant::now();
        let silent = ProcessObservation::Running {
            activity: 0,
            last_output_or_start: start,
        };
        let later = start + Duration::from_secs(1);
        assert!(watch.sample(silent, start).is_none());
        assert!(watch.sample(silent, later).is_some());
        assert!(watch.sample(silent, later).is_none());
        let printed = ProcessObservation::Running {
            activity: 1,
            last_output_or_start: later,
        };
        assert!(watch.sample(printed, later).is_none());
        assert!(watch
            .sample(printed, later + Duration::from_secs(1))
            .is_some());
        assert!(watch.sample(ProcessObservation::Succeeded, later).is_some());
        assert!(watch.sample(ProcessObservation::Succeeded, later).is_none());
    }
}
