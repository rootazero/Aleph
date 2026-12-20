//! Team sessions are scheduler-controlled and queue complete, independent runs.

use std::collections::HashMap;

use crate::gateway::execution_engine::{BusyInputMode, BUSY_INPUT_MODE_KEY};
use crate::routing::session_key::SessionKey;

/// The busy-input policy every team-originated run declares.
///
/// A team run is a WHOLE DISPATCHED INTENT, not a remark. Left unset the gate
/// falls back to `Steer`, and a same-session collision (a member @'ed twice in
/// one round, a task re-dispatched onto a session whose predecessor is still
/// draining) folds the new run's prompt into the running sibling as a bare
/// `UserMessage` and returns `Ok(())` — the dispatcher records a completed run
/// that executed nothing of what it asked, because everything a `RunRequest`
/// carries beyond text (sandbox / workspace / iteration cap / timeout) is
/// resolved AFTER the admission gate. `Queue` leaves the running sibling alone
/// and surfaces `AgentBusy`, which both producers' callers already understand.
pub const TEAM_RUN_BUSY_INPUT_MODE: BusyInputMode = BusyInputMode::Queue;

/// `task_type` of a group-chat member run's session key
/// (`teams::broadcast`, keyed by team id).
pub const TEAM_CHAT_TASK_TYPE: &str = "team_chat";

/// `task_type` of a task-dispatch member run's session key
/// (`teams::dispatcher`, keyed by task id).
pub const TEAM_TASK_TASK_TYPE: &str = "team";

/// Both team producers use task sessions with a read-only mode selector.
#[must_use]
pub fn is_team_session(key: &SessionKey) -> bool {
    matches!(
        key,
        SessionKey::Task { task_type, .. }
            if super::room_session::is_chat_type(task_type) || task_type == TEAM_TASK_TASK_TYPE
    )
}

/// Never persist a task's resolved mode as a user's preference.
pub fn stamp(metadata: &mut HashMap<String, String>) {
    metadata.insert(
        BUSY_INPUT_MODE_KEY.to_string(),
        TEAM_RUN_BUSY_INPUT_MODE.as_wire().to_string(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::session_key::{DmScope, SessionKey};
    use crate::teams::member_provision::{LEADER_ESSENTIAL_TOOLS, WORKER_ESSENTIAL_TOOLS};

    /// The predicate must recognise keys built exactly the way the three
    /// production sites build them — same constructor, same constants.
    #[test]
    fn is_team_session_matches_both_team_run_producers() {
        assert!(is_team_session(&SessionKey::task(
            "alice",
            TEAM_CHAT_TASK_TYPE,
            "squad"
        )));
        assert!(is_team_session(&SessionKey::task(
            "alice",
            TEAM_TASK_TASK_TYPE,
            "task-1"
        )));
    }

    /// `SessionKey::task` normalizes `task_type`; if that ever mangled the two
    /// constants the predicate would still match the *constructed* key above
    /// while missing every key parsed back from storage. Pin the round trip.
    #[test]
    fn team_task_types_survive_key_serialization() {
        for task_type in [TEAM_CHAT_TASK_TYPE, TEAM_TASK_TASK_TYPE] {
            let key = SessionKey::task("alice", task_type, "id-1");
            let parsed = SessionKey::parse(&key.to_key_string()).expect("must parse");
            assert!(
                is_team_session(&parsed),
                "`{task_type}` did not survive the key round trip: {}",
                key.to_key_string()
            );
        }
    }

    #[test]
    fn is_team_session_rejects_non_team_sessions() {
        assert!(!is_team_session(&SessionKey::main("alice")));
        assert!(!is_team_session(&SessionKey::dm(
            "alice",
            "telegram",
            "u1",
            DmScope::PerPeer
        )));
        assert!(!is_team_session(&SessionKey::task(
            "alice", "cron", "daily"
        )));
    }

    #[test]
    fn stamp_only_sets_busy_policy() {
        let mut metadata = HashMap::new();
        stamp(&mut metadata);
        assert_eq!(metadata.len(), 1);
        assert!(metadata.contains_key(BUSY_INPUT_MODE_KEY));
    }

    /// The wire value the gate parses must be `queue` — not merely "some
    /// busy-input key is present". A typo here reads back as the `Steer`
    /// fallback (`from_wire` maps every unknown string to it), which is
    /// exactly the silent inline-fold this stamp exists to prevent.
    #[test]
    fn stamp_writes_the_queue_busy_input_mode() {
        let mut metadata = HashMap::new();
        stamp(&mut metadata);
        assert_eq!(
            metadata.get(BUSY_INPUT_MODE_KEY).map(String::as_str),
            Some("queue")
        );
        assert_eq!(
            BusyInputMode::from_metadata(&metadata),
            BusyInputMode::Queue,
            "the gate must parse a team run's stamp back as Queue"
        );
    }

    #[test]
    fn team_keeps_member_tools() {
        use crate::config::types::policies::session_mode::ToolPresentation;
        use crate::config::types::policies::SessionMode;
        let view = ToolPresentation::PreserveConfigured;
        for name in WORKER_ESSENTIAL_TOOLS
            .iter()
            .chain(LEADER_ESSENTIAL_TOOLS.iter())
        {
            assert!(!view.defers_tool(name), "team protocol requires {name}");
        }
        assert!(SessionMode::Chat.defers_tool("task_create"));
        let granted = vec!["task_create".to_string()];
        assert_eq!(view.effective_core_tools(&granted), granted);
        assert!(view.defers_tool("browser_click"));
    }
}
