//! The Desktop Capability's authenticated Gateway wire contract.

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
pub const VERIFY: &str = "capabilities.desktop.verify";
pub const SCREENSHOT: &str = "capabilities.desktop.screenshot";

pub const MAX_VALUE_BYTES: usize = 65_536;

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
