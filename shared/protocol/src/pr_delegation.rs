use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "u8", into = "u8")]
#[schemars(extend("const" = 1))]
pub enum Version {
    V1,
}

impl TryFrom<u8> for Version {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::V1),
            _ => Err("unsupported PR delegation version"),
        }
    }
}

impl From<Version> for u8 {
    fn from(version: Version) -> Self {
        match version {
            Version::V1 => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DelegationId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct AttemptId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct OperationId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub session: String,
    pub source: String,
    pub account: String,
    pub repository: String,
    pub pr: u32,
    pub step: String,
    pub deadline: i64,
    pub read_limit: u32,
    pub destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub source: String,
    pub account: String,
    pub destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    PreviewCreate {
        version: Version,
        operation_id: OperationId,
        draft: Draft,
    },
    ConfirmCreate {
        version: Version,
        operation_id: OperationId,
        handle: String,
    },
    List {
        version: Version,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_presets: bool,
    },
    Get {
        version: Version,
        delegation_id: DelegationId,
    },
    Lookup {
        version: Version,
        operation_id: OperationId,
    },
    Pause {
        version: Version,
        operation_id: OperationId,
        delegation_id: DelegationId,
        control_version: u64,
    },
    PreviewResume {
        version: Version,
        operation_id: OperationId,
        delegation_id: DelegationId,
        control_version: u64,
    },
    ConfirmResume {
        version: Version,
        operation_id: OperationId,
        delegation_id: DelegationId,
        control_version: u64,
        handle: String,
    },
    Revoke {
        version: Version,
        operation_id: OperationId,
        delegation_id: DelegationId,
        control_version: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Draft {
        version: Version,
        draft: Draft,
        panel: String,
    },
    Preview {
        version: Version,
        operation_id: OperationId,
        handle: String,
        expires_at: i64,
        previous_agent: Option<AgentBinding>,
        terms: Terms,
    },
    List {
        version: Version,
        as_of: i64,
        views: Vec<View>,
        // V1 peers reject unknown fields, so only opted-in clients get this projection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presets: Option<Vec<Preset>>,
    },
    Detail {
        version: Version,
        view: View,
    },
    Error {
        version: Version,
        reason: Reason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentBinding {
    pub agent_id: String,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub draft: Draft,
    pub owner: String,
    pub scope: String,
    pub agent: AgentBinding,
    pub source_instance: String,
    pub recipient: String,
    pub interval_ms: i64,
    pub last_planned_read: Option<i64>,
    pub reads_remaining: u32,
    pub notifications_remaining: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub delegation_id: DelegationId,
    pub control_version: u64,
    pub as_of: i64,
    pub phase: Phase,
    pub delivery: Delivery,
    pub reason: Option<Reason>,
    pub available_actions: Vec<Control>,
    pub details: Option<Details>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Details {
    pub terms: Terms,
    pub confirmed_at: i64,
    pub next_read: Option<i64>,
    pub observation: Option<Observation>,
    pub gap: Option<Gap>,
    pub attempts: Vec<Attempt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub observed_at: i64,
    pub head: String,
    pub run: String,
    pub check: Check,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    Pending {},
    Running {},
    Passed {},
    Failed { failed_step: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub start: i64,
    pub end: Option<i64>,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub attempt_id: AttemptId,
    pub admitted_at: i64,
    pub settled_at: Option<i64>,
    pub kind: AttemptKind,
    pub reason: Option<Reason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttemptKind {
    Read,
    Send,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Pause,
    Resume,
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Waiting,
    Reading,
    Candidate,
    Sending,
    Paused,
    Revoked,
    Expired,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Unused,
    Sending,
    NotSent,
    Delivered,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Forbidden,
    BindingChanged,
    BudgetExhausted,
    Backoff,
    UnknownOutcome,
    Conflict,
    InvalidDraft,
    InvalidSnapshot,
    InvalidConfirmation,
    Unavailable,
    Disconnected,
    Paused,
    Revoked,
    Expired,
    Restarted,
    RateLimited,
    ClockRollback,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn preview() -> Value {
        json!({
            "version": 1, "action": "preview_create", "operation_id": "op",
            "draft": {
                "session": "S", "source": "checks", "account": "A",
                "repository": "example/app", "pr": 412, "step": "unit-test",
                "deadline": 3600000, "read_limit": 12, "destination": "inbox-a"
            }
        })
    }

    #[test]
    fn wire_denies_authority_fields() {
        let valid = preview();
        assert!(serde_json::from_value::<Operation>(valid.clone()).is_ok());
        for (field, value) in [
            ("version", json!(2)),
            ("action", json!("send")),
            ("owner", json!("alice")),
            ("reads_remaining", json!(12)),
            ("agent_revision", json!(3)),
            ("confirmed", json!(true)),
        ] {
            let mut forged = valid.clone();
            forged[field] = value.clone();
            assert!(
                serde_json::from_value::<Operation>(forged).is_err(),
                "{field}"
            );
            let mut forged = valid.clone();
            forged["draft"][field] = value;
            assert!(
                serde_json::from_value::<Operation>(forged).is_err(),
                "draft.{field}"
            );
        }
        for forged in [
            json!({"version": 1, "action": "list", "owner": "alice"}),
            json!({"version": 1, "action": "confirm_create", "operation_id": "op", "handle": "ticket", "confirmed": true}),
            json!({"version": 1, "action": "confirm_create", "operation_id": "op"}),
            json!({"version": 1, "action": "revoke", "delegation_id": "d", "operation_id": "op"}),
            json!({"action": "list"}),
        ] {
            assert!(serde_json::from_value::<Operation>(forged).is_err());
        }
    }

    #[test]
    fn draft_navigation_has_no_confirmation_handle() {
        let wire = json!({"version": 1, "result": "draft", "draft": preview()["draft"],
            "panel": "Scheduled tasks / PR delegations"});
        let reply: Reply = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(reply).unwrap(), wire);
    }

    #[test]
    fn management_actions_round_trip() {
        for wire in [
            preview(),
            json!({"version": 1, "action": "confirm_create", "operation_id": "op", "handle": "ticket"}),
            json!({"version": 1, "action": "list"}),
            json!({"version": 1, "action": "get", "delegation_id": "d"}),
            json!({"version": 1, "action": "lookup", "operation_id": "op"}),
            json!({"version": 1, "action": "pause", "operation_id": "op", "delegation_id": "d", "control_version": 3}),
            json!({"version": 1, "action": "preview_resume", "operation_id": "op", "delegation_id": "d", "control_version": 3}),
            json!({"version": 1, "action": "confirm_resume", "operation_id": "op", "delegation_id": "d", "control_version": 3, "handle": "ticket"}),
            json!({"version": 1, "action": "revoke", "operation_id": "op", "delegation_id": "d", "control_version": 3}),
        ] {
            let operation: Operation = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(operation).unwrap(), wire);
        }
    }

    #[test]
    fn revoked_view_can_show_late_delivery_without_business_evidence() {
        let wire = json!({"version": 1, "result": "detail", "view": {
            "delegation_id": "d", "control_version": 4, "as_of": 123,
            "phase": "revoked", "delivery": "delivered", "reason": "revoked",
            "available_actions": [], "details": null
        }});
        let reply: Reply = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(reply).unwrap(), wire);
        let mut invalid = wire;
        invalid["view"]["delivery"] = json!("maybe");
        assert!(serde_json::from_value::<Reply>(invalid).is_err());
    }
}
