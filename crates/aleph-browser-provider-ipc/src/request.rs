use std::borrow::Cow;
use std::net::SocketAddr;

use aleph_protocol::browser_live::{BrowserTargetBinding, InterventionEnd};
use aleph_slot_api::browser::{
    validate_browser_operation, ActionTarget, BrowserError, BrowserFailureClass, BrowserOperation,
    BrowserReply, EffectVerification, Engine, RecordStartOptions, ScreenshotOpts,
};
use aleph_slot_api::scope_id::{is_composed_id, GLOBAL_NS, NS_SEP, OWNER_USER_ID};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{BrowserDriver, BrowserSystemConfig, ProfileConfig, SsrfConfig};
use crate::{
    AttachViewer, ControlEvent, TransferChunk, TransferId, TransferManifest, ViewerAttachment,
    ViewerFrame, ViewerInput, ViewerInputReply, MAX_TRANSFER_BYTES, PROTOCOL_VERSION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol: u16,
    pub generation: u64,
    pub revision: String,
    pub config_revision: u64,
    pub settings: BrowserSystemConfig,
    pub bulk: BulkEndpoint,
}

/// A one-use challenge delivered only through inherited stdin.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkEndpoint {
    pub addr: SocketAddr,
    pub challenge: [u8; 32],
}

impl std::fmt::Debug for BulkEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BulkEndpoint")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkHello {
    pub generation: u64,
    pub challenge: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub protocol: u16,
    pub generation: u64,
    pub revision: String,
    pub config_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProfileScope {
    MachineOwner,
    Principal { id: String },
}

/// Issued by Core after it authorizes a configured profile for an actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedProfile {
    pub name: String,
    pub scope: ProfileScope,
}

impl ProfileScope {
    pub fn principal(&self) -> Option<&str> {
        match self {
            Self::MachineOwner => None,
            Self::Principal { id } => Some(id),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagedUpload {
    pub transfer: TransferId,
    pub basename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Browser {
        operation: BrowserOperation,
    },
    Pdf {
        tab_id: String,
        destination: TransferId,
    },
    SaveState {
        destination: TransferId,
    },
    LoadState {
        source: TransferId,
    },
    Screenshot {
        tab_id: String,
        opts: ScreenshotOpts,
        destination: TransferId,
    },
    RecordStart {
        tab_id: String,
        options: RecordStartOptions,
        destination: TransferId,
    },
    Upload {
        tab_id: String,
        target: Option<ActionTarget>,
        files: Vec<StagedUpload>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub generation: u64,
    pub id: u64,
    pub request: Request,
}

/// Only Core can attach this binding to a verified worktree request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedPreview {
    pub process_id: [u8; 16],
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    RevokeWorktreePreview {
        scope: [u8; 32],
        process_id: [u8; 16],
    },
    WorktreePreview {
        scope: [u8; 32],
        managed: Option<ManagedPreview>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manual_group: Option<[u8; 16]>,
        operation: aleph_protocol::browser_workspace::WorkspaceRequest,
    },
    Workspace {
        principal: String,
        operation: aleph_protocol::browser_workspace::WorkspaceRequest,
    },
    Execute {
        profile: AuthorizedProfile,
        operation: Operation,
    },
    Qa {
        profile: AuthorizedProfile,
        query: QaRequest,
    },
    ListProfiles {
        scope: ProfileScope,
    },
    PrepareEngine {
        profile: AuthorizedProfile,
        requested: Option<Engine>,
    },
    SwitchEngine {
        profile: AuthorizedProfile,
        engine: Engine,
        migrate: bool,
    },
    Cancel {
        request_id: u64,
    },
    ApplyConfig {
        revision: u64,
        ssrf: SsrfConfig,
    },
    AttachViewer {
        viewer: AttachViewer,
    },
    ViewerInput {
        attachment: ViewerAttachment,
        input: ViewerInput,
    },
    ReleaseViewer {
        attachment: ViewerAttachment,
    },
    RevokeViewer {
        attachment: ViewerAttachment,
        reason: InterventionEnd,
    },
    RenderPdf {
        source: TransferId,
        destination: TransferId,
        timeout_ms: u64,
    },
    BeginTransfer {
        manifest: TransferManifest,
    },
    FinishTransfer {
        transfer: TransferId,
    },
    DiscardTransfer {
        transfer: TransferId,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaRequest {
    pub tab_id: Option<String>,
    pub conditions: Vec<aleph_slot_api::browser::WaitCondition>,
    pub console: bool,
    pub network: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaObservation {
    pub tab_id: String,
    pub expected: Vec<bool>,
    pub console_before: Option<String>,
    pub console_after: Option<String>,
    pub network_before: Option<String>,
    pub network_after: Option<String>,
    pub driver: crate::config::BrowserDriver,
    pub engine: Option<Engine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserReceipt {
    pub target: BrowserTargetBinding,
    pub document_epoch: u64,
}

/// What a completed `switch_engine` actually moved.
///
/// Counts, not booleans: "the switch succeeded" and "the switch carried your
/// login" are different facts, and only the numbers tell them apart.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchReport {
    pub from: Engine,
    pub to: Engine,
    pub cookies_moved: usize,
    pub tabs_reopened: usize,
    pub local_storage_origins: usize,
    /// Everything the migration could not carry. Rendered to the model
    /// verbatim; empty means nothing was lost, not "nothing was checked".
    pub warnings: Vec<String>,
    /// The new page tree, or `None` when the switch landed but the tree could
    /// not be read. `None` is not a failure of the switch — see
    /// `switch_engine`'s note on the point of no return — and
    /// the reason is in [`Self::warnings`].
    pub snapshot: Option<aleph_slot_api::browser::SnapshotOutput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplyEnvelope {
    pub generation: u64,
    pub id: u64,
    pub reply: Reply,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Workspace {
        result: aleph_protocol::browser_workspace::WorkspaceReply,
    },
    Executed {
        value: BrowserReply,
        receipt: Option<BrowserReceipt>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effect: Option<EffectVerification>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact: Option<TransferManifest>,
    },
    QaObserved {
        observation: QaObservation,
    },
    Profiles {
        profiles: Vec<(String, bool)>,
    },
    EnginePrepared {
        engine: Option<Engine>,
    },
    EngineSwitched {
        report: SwitchReport,
    },
    ConfigApplied {
        revision: u64,
    },
    ViewerAttached {
        attachment: ViewerAttachment,
    },
    ViewerInput {
        result: ViewerInputReply,
    },
    Artifact {
        manifest: TransferManifest,
    },
    Acknowledged,
    Failed {
        disposition: DispatchDisposition,
        error: Failure,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchDisposition {
    NotDispatched,
    Completed,
    OutcomeUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Admission,
    InvalidRequest,
    Browser,
    PlaywrightCliMissing,
    Transport,
    Timeout,
    Artifact,
    StaleViewer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub kind: FailureKind,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_class: Option<BrowserFailureClass>,
}

impl Failure {
    pub fn new(kind: FailureKind, detail: impl ToString) -> Self {
        Self {
            kind,
            detail: detail.to_string(),
            browser_class: None,
        }
    }

    pub fn from_browser(kind: FailureKind, error: &BrowserError) -> Self {
        Self {
            kind,
            detail: error.to_string(),
            browser_class: Some(error.failure_class()),
        }
    }
}

/// Reliable output from the control connection, ordered with replies.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlMessage {
    Reply {
        reply: ReplyEnvelope,
    },
    Event {
        event: ControlEvent,
    },
    /// Complete generation demand, emitted before replies that change resource liveness.
    Demand {
        generation: u64,
        active: bool,
    },
}

/// Large messages use a separate connection so a partial bulk write cannot
/// block cancellation, revocation or config acknowledgement.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BulkMessage {
    Artifact {
        generation: u64,
        chunk: TransferChunk,
    },
    Frame {
        frame: ViewerFrame,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("browser provider protocol version mismatch")]
    Protocol,
    #[error("browser provider generation mismatch")]
    Generation,
    #[error("browser provider revision mismatch")]
    Revision,
    #[error("browser provider request ID mismatch")]
    Id,
    #[error("browser provider request has an invalid configured profile or principal")]
    Profile,
    #[error("browser provider paths must use authorized staged artifacts")]
    Artifact,
    #[error("browser provider rejected native operation")]
    Operation,
    #[error("browser provider bulk endpoint is not private")]
    BulkEndpoint,
}

impl Hello {
    pub fn validate(&self, revision: &str) -> Result<(), ValidationError> {
        if self.protocol != PROTOCOL_VERSION {
            return Err(ValidationError::Protocol);
        }
        validate_generation(self.generation, self.generation)?;
        if self.revision != revision || revision.is_empty() {
            return Err(ValidationError::Revision);
        }
        if !self.bulk.addr.ip().is_loopback() || self.bulk.addr.port() == 0 {
            return Err(ValidationError::BulkEndpoint);
        }
        Ok(())
    }
}

impl Ready {
    pub fn validate(&self, hello: &Hello) -> Result<(), ValidationError> {
        if self.protocol != hello.protocol || self.protocol != PROTOCOL_VERSION {
            return Err(ValidationError::Protocol);
        }
        validate_generation(self.generation, hello.generation)?;
        if self.revision != hello.revision || self.config_revision != hello.config_revision {
            return Err(ValidationError::Revision);
        }
        Ok(())
    }
}

impl ProfileScope {
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Principal { id }
                if !safe_segment(id)
                    || id.contains(NS_SEP)
                    || matches!(id.as_str(), GLOBAL_NS | OWNER_USER_ID) =>
            {
                Err(ValidationError::Profile)
            }
            _ => Ok(()),
        }
    }
}

impl AuthorizedProfile {
    /// Apply the profile admission check using persisted configuration only.
    pub fn configured_profile<'a>(
        &self,
        settings: &'a BrowserSystemConfig,
    ) -> Result<Cow<'a, ProfileConfig>, BrowserError> {
        let not_found = || BrowserError::ProfileNotFound(self.name.clone());
        self.validate().map_err(|_| not_found())?;
        let profile = settings
            .configured_profile(&self.name)
            .ok_or_else(not_found)?;
        if self.scope.principal().is_some() && profile.driver == BrowserDriver::ExistingSession {
            return Err(BrowserError::ActionFailed(format!(
                "profile '{}' attaches to the machine owner's own Chrome, which is not \
                 available to other users; use a managed profile such as 'default'",
                self.name
            )));
        }
        Ok(profile)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if !safe_segment(&self.name) || is_composed_id(&self.name) {
            return Err(ValidationError::Profile);
        }
        self.scope.validate()
    }
}

fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && !value.contains(['/', '\\', ':'])
        && !value.chars().any(char::is_control)
}

impl Operation {
    fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Browser { operation } => {
                match operation {
                    BrowserOperation::Pdf { .. }
                    | BrowserOperation::SaveState { .. }
                    | BrowserOperation::LoadState { .. }
                    | BrowserOperation::Upload { .. } => return Err(ValidationError::Artifact),
                    BrowserOperation::RecordStart { options, .. } if options.path.is_some() => {
                        return Err(ValidationError::Artifact);
                    }
                    _ => {}
                }
                validate_browser_operation(operation).map_err(|_| ValidationError::Operation)
            }
            Self::RecordStart { options, .. }
                if options.path.is_some() || options.ffmpeg.is_some() =>
            {
                Err(ValidationError::Artifact)
            }
            Self::Upload { files, .. }
                if files.iter().any(|file| !safe_segment(&file.basename)) =>
            {
                Err(ValidationError::Artifact)
            }
            _ => Ok(()),
        }
    }
}

impl RequestEnvelope {
    pub fn validate(&self, generation: u64) -> Result<(), ValidationError> {
        validate_generation(self.generation, generation)?;
        validate_id(self.id, self.id)?;
        match &self.request {
            Request::Execute { profile, operation } => {
                profile.validate()?;
                operation.validate()
            }
            Request::Qa { profile, query } => {
                profile.validate()?;
                if query.conditions.len() > 18 || !(500..=30_000).contains(&query.timeout_ms) {
                    return Err(ValidationError::Operation);
                }
                Ok(())
            }
            Request::ListProfiles { scope } => scope.validate(),
            Request::Workspace { principal, .. }
                if principal.is_empty() || principal.len() > 256 || principal.contains('\0') =>
            {
                Err(ValidationError::Operation)
            }
            Request::PrepareEngine { profile, .. } | Request::SwitchEngine { profile, .. } => {
                profile.validate()
            }
            Request::Cancel { request_id } if *request_id == 0 || *request_id == self.id => {
                Err(ValidationError::Id)
            }
            Request::AttachViewer { viewer }
                if viewer.resource_id.is_empty()
                    || viewer.permissions.is_empty()
                    || viewer.expires_at_ms <= 0
                    || viewer
                        .permissions
                        .iter()
                        .enumerate()
                        .any(|(i, permission)| viewer.permissions[..i].contains(permission)) =>
            {
                Err(ValidationError::Operation)
            }
            Request::ViewerInput { attachment, .. }
            | Request::ReleaseViewer { attachment }
            | Request::RevokeViewer { attachment, .. } => {
                validate_generation(attachment.generation, generation)
            }
            Request::BeginTransfer { manifest } if manifest.len > MAX_TRANSFER_BYTES => {
                Err(ValidationError::Artifact)
            }
            Request::RenderPdf {
                source,
                destination,
                ..
            } if source == destination => Err(ValidationError::Artifact),
            _ => Ok(()),
        }
    }
}

impl ReplyEnvelope {
    pub fn validate(&self, generation: u64, id: u64) -> Result<(), ValidationError> {
        validate_generation(self.generation, generation)?;
        validate_id(self.id, id)?;
        if let Reply::ViewerAttached { attachment } = &self.reply {
            validate_generation(attachment.generation, generation)?;
        }
        Ok(())
    }
}

fn validate_generation(actual: u64, expected: u64) -> Result<(), ValidationError> {
    if actual == 0 || actual != expected {
        return Err(ValidationError::Generation);
    }
    Ok(())
}

fn validate_id(actual: u64, expected: u64) -> Result<(), ValidationError> {
    if actual == 0 || actual != expected {
        return Err(ValidationError::Id);
    }
    Ok(())
}
