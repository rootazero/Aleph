use std::num::NonZeroU64;

use aleph_protocol::browser_live::{
    BrowserLiveState, BrowserTargetBinding, CaptureElementRequest, CaptureElementResult,
    ClosedReason, ControlRequest, ControlResult, HumanInputRequest, HumanInputResult,
    InterventionEnd, InterventionSummary, ViewerBinding, ViewerPermission, ViewerWsFrameHeader,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerAttachment {
    pub id: NonZeroU64,
    pub generation: u64,
    pub binding: ViewerBinding,
    pub document_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachViewer {
    pub resource_id: String,
    pub binding: ViewerBinding,
    pub permissions: Vec<ViewerPermission>,
    pub expires_at_ms: i64,
    pub document_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerInput {
    Input { input: HumanInputRequest },
    Take { request: ControlRequest },
    Cede { request: ControlRequest },
    SelectFrame,
    CaptureElement { request: CaptureElementRequest },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerInputReply {
    Input { result: HumanInputResult },
    Control { result: ControlResult },
    SelectionFrame { frame: ViewerFrame },
    CapturedElement { result: CaptureElementResult },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerFrame {
    pub attachment: ViewerAttachment,
    pub header: ViewerWsFrameHeader,
    #[serde(with = "crate::artifact::bytes")]
    pub jpeg: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryCause {
    TopLevelNavigation,
    SameDocumentNavigation,
    AgentNavigation,
    HumanNavigation,
    EventGap,
    Unattributed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlEvent {
    pub generation: u64,
    pub seq: NonZeroU64,
    pub event: Event,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    DocumentBoundary {
        profile: String,
        browser_session_id: String,
        target_id: Option<String>,
        epochs: Vec<(String, u64)>,
        cause: BoundaryCause,
    },
    TargetClosed {
        target: BrowserTargetBinding,
        reason: ClosedReason,
    },
    SessionClosed {
        profile: String,
        browser_session_id: String,
        reason: ClosedReason,
    },
    ViewerReleased {
        attachment: ViewerAttachment,
        reason: InterventionEnd,
    },
    ViewerState {
        attachment: ViewerAttachment,
        state: BrowserLiveState,
    },
    Intervention {
        summary: InterventionSummary,
    },
}
