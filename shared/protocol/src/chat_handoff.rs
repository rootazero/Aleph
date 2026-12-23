//! Wire types for changing the agent of an existing personal chat.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchAgent {
    pub session_key: String,
    pub agent_id: String,
    #[serde(with = "revision")]
    pub expected_revision: u64,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentBinding {
    pub agent_id: String,
    #[serde(with = "revision")]
    pub revision: u64,
    /// A snapshot only. Both send and switch must recheck admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<SwitchBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchBlock {
    Shared,
    UnknownOrigin,
    ReadOnly,
    Running,
    Approval,
    Queue,
    Uncertain,
    Continuation,
}

/// Flatten into a `chat.history` row only when the reply author is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryAuthor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_agent_id: Option<String>,
}

mod revision {
    use serde::{Deserialize, Deserializer, Serializer};

    fn checked(value: u64) -> Result<u64, &'static str> {
        if value > (1 << 53) - 1 {
            return Err("agent revision exceeds JavaScript's safe integer range");
        }
        Ok(value)
    }

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(checked(*value).map_err(serde::ser::Error::custom)?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        checked(u64::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn switch_wire_round_trip() {
        let request = SwitchAgent {
            session_key: "agent:main:main".into(),
            agent_id: "b".into(),
            expected_revision: 9_007_199_254_740_991,
            request_id: "retry-1".into(),
        };
        assert_eq!(
            serde_json::to_value(SwitchBlock::UnknownOrigin).unwrap(),
            "unknown_origin"
        );
        assert_eq!(
            serde_json::from_value::<SwitchAgent>(serde_json::to_value(&request).unwrap()).unwrap(),
            request
        );
        assert_eq!(
            to_value(&request).unwrap(),
            json!({
                "session_key": "agent:main:main",
                "agent_id": "b",
                "expected_revision": 9_007_199_254_740_991_u64,
                "request_id": "retry-1"
            })
        );
        for reason in [
            "shared",
            "unknown_origin",
            "read_only",
            "running",
            "approval",
            "queue",
            "uncertain",
            "continuation",
        ] {
            let wire = json!({"agent_id": "main", "revision": 1, "blocked": reason});
            assert_eq!(
                to_value(from_value::<AgentBinding>(wire.clone()).unwrap()).unwrap(),
                wire
            );
        }
    }

    #[test]
    fn missing_or_null_block_and_unknown_reply_author() {
        for wire in [
            json!({"agent_id": "main", "revision": 0}),
            json!({"agent_id": "main", "revision": 0, "blocked": null}),
        ] {
            assert_eq!(from_value::<AgentBinding>(wire).unwrap().blocked, None);
        }
        assert_eq!(
            from_value::<HistoryAuthor>(json!({}))
                .unwrap()
                .author_agent_id,
            None
        );
        assert_eq!(
            to_value(HistoryAuthor {
                author_agent_id: Some("b".into())
            })
            .unwrap(),
            json!({"author_agent_id": "b"})
        );
    }

    #[test]
    fn unsafe_revisions_fail_in_both_directions() {
        let overflow = 9_007_199_254_740_992_u64;
        let request = json!({
            "session_key": "s",
            "agent_id": "b",
            "expected_revision": overflow,
            "request_id": "r"
        });
        assert!(from_value::<SwitchAgent>(request).is_err());
        assert!(
            from_value::<AgentBinding>(json!({"agent_id": "b", "revision": overflow})).is_err()
        );
        assert!(to_value(SwitchAgent {
            session_key: "s".into(),
            agent_id: "b".into(),
            expected_revision: overflow,
            request_id: "r".into()
        })
        .is_err());
        assert!(to_value(AgentBinding {
            agent_id: "b".into(),
            revision: overflow,
            blocked: None
        })
        .is_err());
    }
}
