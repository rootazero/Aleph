//! `gateway.metrics.run_concurrency`, as one shape.
//!
//! The server built this response as a `serde_json::json!` envelope and the
//! Panel parsed it into a hand-written mirror in
//! `interfaces/webchat/src/api/system.rs`. Two shapes for one wire contract:
//! the mirror can only ever prove it is a *superset* reader of what the
//! literal happens to emit, so a renamed key on the server degrades to a
//! `#[serde(default)]` zero on the client — a saturated engine rendering as an
//! idle one (criterion #10).
//!
//! The envelope is now a type. The server constructs it, the Panel
//! deserialises it, and a rename is a compile error on both sides.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A claimed session waits for capacity until the execution gate admits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunPhase {
    Queued,
    Running,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRegistration {
    pub run_id: String,
    pub phase: RunPhase,
}

/// The whole `gateway.metrics.run_concurrency` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConcurrencyMetrics {
    /// Run-slot occupancy across the server.
    #[serde(default)]
    pub run_concurrency: RunConcurrency,
    /// Session keys with a run in flight, filtered to what the caller may see.
    ///
    /// The cold-load seed for the very dots `stream.running_set_changed` keeps
    /// live — the two move together or a member's sidebar leaks or lies.
    #[serde(default)]
    pub running_sessions: Vec<String>,
    /// Run details for the same visible keys and revision, when supported.
    #[serde(default)]
    pub registrations: HashMap<String, RunRegistration>,
    /// Registry revision captured with `running_sessions` before visibility filtering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_seq: Option<u64>,
    /// Messages parked in the per-session busy wait lanes — the backlog
    /// *behind* the run slots.
    #[serde(default)]
    pub busy_queue: BusyQueueMetrics,
}

/// Run-slot occupancy, as the concurrency limiter reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConcurrency {
    /// Slots currently held, server-wide.
    #[serde(default)]
    pub global_in_use: usize,
    /// Total slots configured, server-wide.
    #[serde(default)]
    pub global_total: usize,
    /// The agent-wide sub-cap. Zero means there is no shared agent cap:
    /// independent groups may each have limits, and the global cap still applies.
    #[serde(default)]
    pub per_agent_cap: usize,
    /// With grouped limits, ordinary chats share one group per agent and
    /// each independent worktree has another. Never divide agent totals by this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_group_cap: Option<usize>,
    /// Runs blocked waiting for a slot — the depth behind the semaphores.
    #[serde(default)]
    pub waiting: usize,
    /// Per-agent in-use counts, for agents holding at least one run.
    ///
    /// **`None` is withheld, `Some([])` is "no agent is busy".** They are
    /// different answers and the wire keeps them apart: the field names agent
    /// personas, which are server-global configuration, so dropping it is a
    /// privilege decision — and a member who saw an empty array would read
    /// "the server is idle" off a fact that was simply not shown to them
    /// (criterion #17: a wrong label costs more than a missing one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_agent: Option<Vec<AgentSlotUsage>>,
}

/// One agent's live run-slot usage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSlotUsage {
    /// The agent id — the memory/storage isolation boundary.
    #[serde(default)]
    pub agent_id: String,
    /// Slots this agent currently holds.
    #[serde(default)]
    pub in_use: usize,
}

/// The queue behind the run slots.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusyQueueMetrics {
    /// Messages waiting across every lane. Process-wide for every caller: it
    /// is load, not whose work it is.
    #[serde(default)]
    pub total_waiting: usize,
    /// Per-session backlog, deepest lane first, filtered to what the caller
    /// may see — the same narrowing
    /// [`RunConcurrencyMetrics::running_sessions`] gets, because these keys
    /// name sessions too.
    #[serde(default)]
    pub per_session: Vec<SessionQueueDepth>,
}

/// One session's queued-message backlog.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionQueueDepth {
    /// The session whose lane this is.
    #[serde(default)]
    pub session_key: String,
    /// Messages parked in it.
    #[serde(default)]
    pub depth: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A response from a server predating `busy_queue` still parses, and the
    /// missing backlog reads as zero rather than failing the whole gauge.
    #[test]
    fn an_older_response_parses_without_the_queue() {
        let m: RunConcurrencyMetrics = serde_json::from_value(serde_json::json!({
            "run_concurrency": { "global_in_use": 2, "global_total": 8 },
            "running_sessions": ["agent:main:main"],
        }))
        .expect("parse");
        assert_eq!(m.run_concurrency.global_in_use, 2);
        assert_eq!(m.run_concurrency.per_group_cap, None);
        assert_eq!(m.running_seq, None);
        assert!(m.registrations.is_empty());
        assert_eq!(m.busy_queue.total_waiting, 0);
        assert!(m.busy_queue.per_session.is_empty());
    }

    /// The privilege drop is an absent key; "no agent is busy" is an empty
    /// array. A reader must be able to tell them apart, which is the whole
    /// reason this field is an `Option` rather than a `Vec` that goes empty.
    #[test]
    fn a_withheld_per_agent_is_absent_and_an_idle_one_is_empty() {
        let withheld = serde_json::to_value(RunConcurrencyMetrics::default()).expect("serialize");
        assert!(withheld["run_concurrency"].get("per_agent").is_none());

        let idle = RunConcurrencyMetrics {
            run_concurrency: RunConcurrency {
                per_agent: Some(Vec::new()),
                ..RunConcurrency::default()
            },
            ..RunConcurrencyMetrics::default()
        };
        let v = serde_json::to_value(&idle).expect("serialize");
        assert!(
            v["run_concurrency"]["per_agent"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "an idle server must still show the field: {v:?}"
        );

        let busy = RunConcurrencyMetrics {
            run_concurrency: RunConcurrency {
                per_agent: Some(vec![AgentSlotUsage {
                    agent_id: "main".into(),
                    in_use: 1,
                }]),
                ..RunConcurrency::default()
            },
            ..RunConcurrencyMetrics::default()
        };
        let v = serde_json::to_value(&busy).expect("serialize");
        assert_eq!(v["run_concurrency"]["per_agent"][0]["agent_id"], "main");
    }

    #[test]
    fn activity_registrations_use_lowercase_phases() {
        let registrations = serde_json::json!({
            "a": {"run_id":"r1", "phase":"queued"},
            "b": {"run_id":"r2", "phase":"running"},
        });
        let m: RunConcurrencyMetrics = serde_json::from_value(serde_json::json!({
            "registrations": registrations,
        }))
        .unwrap();
        assert_eq!(m.registrations["a"].phase, RunPhase::Queued);
        assert_eq!(m.registrations["b"].phase, RunPhase::Running);
        assert_eq!(
            serde_json::to_value(m).unwrap()["registrations"],
            registrations
        );
    }

    #[test]
    fn the_envelope_round_trips() {
        let m = RunConcurrencyMetrics {
            run_concurrency: RunConcurrency {
                global_in_use: 3,
                global_total: 8,
                per_agent_cap: 2,
                per_group_cap: None,
                waiting: 1,
                per_agent: Some(vec![AgentSlotUsage {
                    agent_id: "ops".into(),
                    in_use: 2,
                }]),
            },
            running_sessions: vec!["agent:ops:main".into()],
            registrations: HashMap::new(),
            running_seq: Some(7),
            busy_queue: BusyQueueMetrics {
                total_waiting: 4,
                per_session: vec![SessionQueueDepth {
                    session_key: "agent:ops:main".into(),
                    depth: 4,
                }],
            },
        };
        let back: RunConcurrencyMetrics =
            serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }
}
