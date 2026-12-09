//! The Desktop Capability's authenticated Gateway wire contract.

use std::io::{self, Write};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::desktop_bridge::methods::ax::AxMutation;

pub const STATUS: &str = "capabilities.desktop.status";
pub const SESSION_OPEN: &str = "capabilities.desktop.session.open";
pub const SESSION_CLOSE: &str = "capabilities.desktop.session.close";
pub const WINDOWS: &str = "capabilities.desktop.windows";
pub const SNAPSHOT: &str = "capabilities.desktop.snapshot";
pub const ACT: &str = "capabilities.desktop.act";
pub const BATCH: &str = "capabilities.desktop.batch";
pub const VERIFY: &str = "capabilities.desktop.verify";
pub const SCREENSHOT: &str = "capabilities.desktop.screenshot";

pub const MAX_VALUE_BYTES: usize = 65_536;
pub const MAX_BATCH_BYTES: usize = 256 * 1024;
pub const MAX_BATCH_ACTIONS: usize = 16;
pub const MAX_STATE_PREDICATES: usize = 8;

pub fn batch_json_fits_limit(value: &Value) -> bool {
    struct Budget(usize);

    impl Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or(io::ErrorKind::InvalidData)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    serde_json::to_writer(Budget(MAX_BATCH_BYTES), value).is_ok()
}

pub fn valid_request_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopStatusRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSessionOpenRequest {}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSessionRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DesktopSessionOpened {
    pub session_id: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSnapshotRequest {
    pub session_id: String,
    pub pid: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopActRequest {
    pub session_id: String,
    pub request_id: String,
    pub element: String,
    pub mutation: AxMutation,
}

impl DesktopActRequest {
    pub fn valid(&self) -> bool {
        valid_request_id(&self.request_id) && valid_action(&self.element, &self.mutation)
    }
}

fn valid_action(element: &str, mutation: &AxMutation) -> bool {
    !element.is_empty()
        && match mutation {
            AxMutation::SetValue { value } => value.len() <= MAX_VALUE_BYTES,
            AxMutation::Perform { action } => !action.trim().is_empty(),
        }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopBatchRequest {
    pub session_id: String,
    pub request_id: String,
    pub plan: DesktopBatchPlan,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopBatchPlan {
    pub actions: Vec<DesktopBatchAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<DesktopBatchObservation>,
}

impl DesktopBatchPlan {
    pub fn valid(&self) -> bool {
        self.validated_json().is_some()
    }

    pub fn validated_json(&self) -> Option<Vec<u8>> {
        if !(1..=MAX_BATCH_ACTIONS).contains(&self.actions.len())
            || !self
                .actions
                .iter()
                .all(|action| valid_action(&action.element, &action.mutation))
            || !self
                .observe
                .as_ref()
                .is_none_or(DesktopBatchObservation::valid)
        {
            return None;
        }
        serde_json::to_vec(self)
            .ok()
            .filter(|plan| plan.len() <= MAX_BATCH_BYTES)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopBatchAction {
    pub element: String,
    pub mutation: AxMutation,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopBatchObservation {
    Snapshot {
        pid: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<u64>,
    },
    Verify {
        pid: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<u64>,
        expect: Vec<StatePredicate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stable_samples: Option<u64>,
    },
}

impl DesktopBatchObservation {
    fn valid(&self) -> bool {
        match self {
            Self::Snapshot { pid, window_id } => *pid > 0 && *window_id != Some(0),
            Self::Verify {
                pid,
                window_id,
                expect,
                ..
            } => *pid > 0 && *window_id != Some(0) && validate_state_predicates(expect).is_ok(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopVerifyRequest {
    pub session_id: String,
    pub pid: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
    pub expect: Vec<StatePredicate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stable_samples: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopScreenshotRequest {
    pub session_id: String,
    pub target: DesktopCaptureTarget,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopCaptureTarget {
    Display { display_id: u32 },
    Window { pid: i32, window_id: u64 },
}

/// What a [`StatePredicate`] asserts about the accessibility tree.
///
/// Each assertion requires positive evidence. The AX walk is bounded, so the
/// predicate language cannot assert that a missing element is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateAssertion {
    /// An element matching the selector is present in the tree.
    Exists,
    /// The target app's focused element matches the selector. Reads the app's
    /// own focus (`ax.query_focused` with the pid), not the system's.
    Focused,
    /// A single matched element's value equals `value` exactly.
    ValueEquals,
    /// A single matched element's value contains `value` (case-sensitive substring).
    ValueContains,
}

/// One postcondition checked over the accessibility tree of the target app by
/// the `verify_state` action.
///
/// Predicates are ANDed. The selector fields (`role` / `title` /
/// `title_contains`) narrow which element the assertion is about; `value` is
/// only read for `value_equals` / `value_contains`. See [`StateAssertion`] for
/// why only presence can be asserted.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct StatePredicate {
    /// The assertion to make about the matched element(s).
    pub assert: StateAssertion,
    /// Match elements whose AX role equals this, e.g. `"AXButton"`. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Match elements whose title/label equals this (case-insensitive). Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Match elements whose title/label contains this substring (case-insensitive).
    /// Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_contains: Option<String>,
    /// The value compared against for `value_equals` / `value_contains`. Required
    /// for those two assertions, ignored by the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Validate the predicate list at the request boundary (fail fast, P7).
pub fn validate_state_predicates(expect: &[StatePredicate]) -> Result<(), String> {
    if expect.is_empty() {
        return Err("verify_state needs at least one `expect` predicate (e.g. \
             {assert:'exists', role:'AXButton', title:'Save'})."
            .to_string());
    }
    if expect.len() > MAX_STATE_PREDICATES {
        return Err(format!(
            "verify_state takes at most {MAX_STATE_PREDICATES} predicates; got {}. Split the check.",
            expect.len()
        ));
    }
    for (i, p) in expect.iter().enumerate() {
        let has_selector = p.role.is_some() || p.title.is_some() || p.title_contains.is_some();
        match p.assert {
            StateAssertion::ValueEquals | StateAssertion::ValueContains => {
                if p.value.is_none() {
                    return Err(format!(
                        "predicate {i} asserts a value but has no `value` to compare against."
                    ));
                }
                if !has_selector {
                    return Err(format!(
                        "predicate {i} needs a selector (role / title / title_contains) so it \
                         names which element's value to read."
                    ));
                }
            }
            StateAssertion::Exists => {
                if !has_selector {
                    return Err(format!(
                        "predicate {i} asserts existence but names no element — give it a \
                         role / title / title_contains selector (asserting that *anything* \
                         exists is always trivially true)."
                    ));
                }
            }
            // `focused` with no selector is meaningful: "something holds focus".
            StateAssertion::Focused => {}
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DesktopResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DesktopCommandError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DesktopCommandError {
    pub code: DesktopErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<DesktopRecovery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopErrorCode {
    InvalidInput,
    PairingRequired,
    PermissionDenied,
    CapabilityUnavailable,
    SessionUnavailable,
    CapacityExceeded,
    RequestConflict,
    RequestUnavailable,
    StaleReference,
    WindowScopeUnsupported,
    AmbiguousTarget,
    TargetUnavailable,
    ApprovalRefused,
    ActionPending,
    ActionInterrupted,
    DeliveryUnknown,
    VerifyMismatch,
    VerifyUnknown,
    OperationFailed,
    TransportFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopRecovery {
    PairDevice,
    PickWindow,
    OpenSession,
    TakeSnapshot,
    LookupReceipt,
    VerifyState,
    RepeatObservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DesktopReceipt {
    pub session_id: String,
    pub request_id: String,
    pub state: DesktopReceiptState,
    pub delivery: DesktopDelivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<DesktopEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DesktopCommandError>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DesktopBatchReceipt {
    pub session_id: String,
    pub request_id: String,
    pub state: DesktopReceiptState,
    pub results: Vec<DesktopBatchStepReceipt>,
    pub delivered_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation: Option<DesktopBatchObservationReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DesktopCommandError>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DesktopBatchObservationReceipt {
    NotStarted,
    Completed {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        recovery: Option<DesktopRecovery>,
    },
    Failed {
        error: DesktopCommandError,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        recovery: Option<DesktopRecovery>,
    },
}

impl DesktopBatchObservationReceipt {
    fn body_mut(&mut self) -> Option<(&mut Option<Value>, &mut Option<DesktopRecovery>)> {
        match self {
            Self::NotStarted => None,
            Self::Completed { data, recovery } | Self::Failed { data, recovery, .. } => {
                Some((data, recovery))
            }
        }
    }

    pub fn take_data(&mut self) -> Option<Value> {
        let (data, recovery) = self.body_mut()?;
        let body = data.take()?;
        *recovery = Some(DesktopRecovery::RepeatObservation);
        Some(body)
    }

    pub fn restore_data(&mut self, body: Value) {
        if let Some((data, recovery)) = self.body_mut() {
            *data = Some(body);
            *recovery = None;
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DesktopBatchStepReceipt {
    NotStarted,
    Pending {
        delivery: DesktopDelivery,
    },
    Completed {
        effect: Option<DesktopEffect>,
    },
    Failed {
        delivery: DesktopDelivery,
        error: Option<DesktopCommandError>,
    },
    DeliveryUnknown {
        error: Option<DesktopCommandError>,
    },
}

impl From<DesktopReceipt> for DesktopBatchStepReceipt {
    fn from(receipt: DesktopReceipt) -> Self {
        match receipt.state {
            DesktopReceiptState::Pending => Self::Pending {
                delivery: receipt.delivery,
            },
            DesktopReceiptState::Succeeded => Self::Completed {
                effect: receipt.effect,
            },
            DesktopReceiptState::Refused | DesktopReceiptState::Failed => Self::Failed {
                delivery: receipt.delivery,
                error: receipt.error,
            },
            DesktopReceiptState::Unknown => Self::DeliveryUnknown {
                error: receipt.error,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopReceiptState {
    Pending,
    Succeeded,
    Refused,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopDelivery {
    Undelivered,
    Submitted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopEffect {
    Confirmed,
    Partial,
    Unverifiable,
    SuspectedNoop,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_plan_checks_action_count_size_and_observation_before_admission() {
        let action = json!({"element":"ref","mutation":{"kind":"set_value","value":"abc"}});
        let plan = |actions| {
            serde_json::from_value::<DesktopBatchPlan>(json!({"actions":actions})).unwrap()
        };
        assert!(!plan(vec![]).valid());
        assert!(plan(vec![action.clone(); MAX_BATCH_ACTIONS]).valid());
        assert!(!plan(vec![action.clone(); MAX_BATCH_ACTIONS + 1]).valid());
        let large_action = json!({"element":"ref","mutation":{"kind":"set_value","value":"a".repeat(MAX_VALUE_BYTES)}});
        assert!(!plan(vec![large_action; 4]).valid());
        let bad_verify =
            json!({"actions":[action], "observe":{"kind":"verify","pid":1,"expect":[]}});
        assert!(!serde_json::from_value::<DesktopBatchPlan>(bad_verify)
            .unwrap()
            .valid());
    }

    #[test]
    fn desktop_capability_wire_round_trip() {
        let request = json!({
            "session_id": "session",
            "request_id": "action-1",
            "element": "ref",
            "mutation": {"kind": "set_value", "value": "a\n "}
        });
        let decoded: DesktopActRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), request);
        let receipt = DesktopReceipt {
            session_id: "session".into(),
            request_id: "action-1".into(),
            state: DesktopReceiptState::Unknown,
            delivery: DesktopDelivery::Unknown,
            effect: None,
            error: None,
        };
        assert_eq!(
            serde_json::to_value(receipt).unwrap(),
            json!({
                "session_id": "session", "request_id": "action-1",
                "state": "unknown", "delivery": "unknown"
            })
        );
        let request = json!({
            "session_id": "session", "pid": 42, "window_id": u64::MAX,
            "expect": [{"assert": "value_contains", "title_contains": "Name", "value": "A"}]
        });
        let decoded: DesktopVerifyRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), request);
        assert_eq!(
            serde_json::to_value(DesktopStatusRequest::default()).unwrap(),
            json!({})
        );
    }
}
