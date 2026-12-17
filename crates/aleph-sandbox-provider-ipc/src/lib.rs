//! Private generation-bound Sandbox provider protocol.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use base64::{prelude::BASE64_STANDARD, Engine};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

pub mod capabilities;
pub mod command;
pub mod config;
pub mod deny_globs;
mod framing;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod git_workspace;
pub mod linux_preflight;
pub mod platform;
pub mod policy;
pub mod protected_paths;
pub mod proxy;
pub mod queue;
pub mod safe_regex;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod workspace_fd;

pub use framing::{packet, read_frame, write_frame, MAX_PAYLOAD_BYTES};

pub const PROVIDER_ID: &str = "aleph-sandbox-provider";
// v5 binds fixed Git requests to the approved repository directory identity.
pub const PROTOCOL_VERSION: u16 = 5;
pub const OBSERVATIONS_ENV: &str = "ALEPH_SANDBOX_OBSERVATIONS";
pub const MAX_STREAM_BYTES: usize = 64 * 1024;
pub const QUEUE_FRAMES: usize = 16;
/// Per-generation execution budget, including the existing 32 background jobs.
/// Both peers enforce this independently of the frame queues.
pub const MAX_IN_FLIGHT_JOBS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionId {
    pub generation: u64,
    pub sequence: u64,
}

pub struct Sequence {
    generation: u64,
    admitted: u64,
}

impl Sequence {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            admitted: 0,
        }
    }

    pub fn admit(&mut self, id: ExecutionId) -> bool {
        if id.generation == self.generation && self.admitted.checked_add(1) == Some(id.sequence) {
            self.admitted = id.sequence;
            true
        } else {
            false
        }
    }

    pub fn owns(&self, id: ExecutionId) -> bool {
        id.generation == self.generation && (1..=self.admitted).contains(&id.sequence)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Foreground,
    ControlledShell,
    FixedJsonl,
    GitObjectType,
    Managed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedRoot {
    pub policy_root: PathBuf,
    pub cwd: PathBuf,
    #[cfg(target_os = "linux")]
    pub fixed_identity: Option<workspace_fd::WorkspaceIdentity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StdinMode {
    None,
    Credited,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    pub mode: ExecutionMode,
    pub capabilities: capabilities::SandboxCapabilities,
    pub root: ApprovedRoot,
    pub program: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub timeout: Duration,
    pub expires_at: SystemTime,
    pub max_output_bytes: usize,
    pub stdin: StdinMode,
    pub stdin_bytes: usize,
    pub live_output: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone)]
pub struct StreamChunk(Vec<u8>);

impl StreamChunk {
    pub fn new(bytes: Vec<u8>) -> std::io::Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_STREAM_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid sandbox stream chunk length",
            ));
        }
        Ok(Self(bytes))
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl Serialize for StreamChunk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64_STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for StreamChunk {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.len() > MAX_STREAM_BYTES.div_ceil(3) * 4 {
            return Err(de::Error::custom(
                "sandbox stream chunk exceeds the encoded length limit",
            ));
        }
        Self::new(BASE64_STANDARD.decode(text).map_err(de::Error::custom)?)
            .map_err(de::Error::custom)
    }
}

/// One complete input frame. The optional LF is part of the byte budget.
#[derive(PartialEq, Eq)]
pub struct TerminalFrame(String);

impl TerminalFrame {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        if input.is_empty()
            || input.len() > 4096
            || input
                .strip_suffix('\n')
                .unwrap_or(input)
                .contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err("invalid terminal text frame");
        }
        Ok(Self(input.to_owned()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Both peers validate the accumulated object ID before committing a
    /// frame. A zero next prefix means the complete line ends in LF.
    pub fn git_prefix(&self, prefix: usize, width: usize) -> Option<usize> {
        let bytes = self.as_bytes();
        let digits = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let length = prefix.checked_add(digits.len())?;
        if !matches!(width, 40 | 64) || length > width || !digits.iter().all(u8::is_ascii_hexdigit)
        {
            return None;
        }
        if digits.len() != bytes.len() {
            return (length == width).then_some(0);
        }
        Some(length)
    }
}

impl std::fmt::Debug for TerminalFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalFrame([redacted])")
    }
}

impl Serialize for TerminalFrame {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TerminalFrame {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// One receiver-owned question. A frame cannot select or change its field.
pub struct TerminalLine {
    field: TerminalState,
    bytes: Vec<u8>,
}

impl TerminalLine {
    pub fn new(field: TerminalState) -> Option<Self> {
        let limit = match field {
            TerminalState::GitObjectType {
                object_id_hex_len: width @ (40 | 64),
            } => usize::from(width),
            TerminalState::FixtureBoolean => 3,
            TerminalState::FixtureColour => 4,
            TerminalState::FixtureText => 128,
            _ => return None,
        };
        Some(Self {
            field,
            bytes: Vec::with_capacity(limit + 1),
        })
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    /// Advance the private dialogue only after a confirmed whole-line write.
    pub fn delivered(&mut self) -> Result<(), &'static str> {
        if !self.bytes.ends_with(b"\n") {
            return Err("incomplete terminal answer");
        }
        self.field = match self.field {
            TerminalState::FixtureBoolean => TerminalState::FixtureColour,
            TerminalState::FixtureColour => TerminalState::FixtureText,
            field => field,
        };
        self.clear();
        Ok(())
    }

    /// Only expose a complete line. Rejection leaves the previous prefix intact.
    pub fn push(&mut self, frame: &TerminalFrame) -> Result<Option<&[u8]>, &'static str> {
        let raw = frame.as_bytes();
        let part = raw.strip_suffix(b"\n").unwrap_or(raw);
        let complete = part.len() != raw.len();
        let choices = |allowed: &[&[u8]]| {
            allowed.iter().any(|word| {
                word.strip_prefix(self.bytes.as_slice())
                    .is_some_and(|tail| {
                        if complete {
                            tail == part
                        } else {
                            tail.starts_with(part)
                        }
                    })
            })
        };
        let valid = match self.field {
            TerminalState::GitObjectType { object_id_hex_len } => frame
                .git_prefix(self.bytes.len(), usize::from(object_id_hex_len))
                .is_some(),
            TerminalState::FixtureBoolean => choices(&[b"yes", b"no"]),
            TerminalState::FixtureColour => choices(&[b"red", b"blue"]),
            TerminalState::FixtureText => self.bytes.len() + part.len() <= 128,
            _ => false,
        };
        if !valid || self.bytes.ends_with(b"\n") {
            return Err("invalid terminal answer");
        }
        self.bytes.extend_from_slice(raw);
        if !complete {
            return Ok(None);
        }
        if matches!(self.field, TerminalState::GitObjectType { .. }) {
            self.bytes.make_ascii_lowercase();
        }
        Ok(Some(&self.bytes))
    }
}

/// Scoped to one execution. The consumer and its generation are provider-owned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalBinding {
    pub consumer: u64,
    pub generation: u64,
    pub sequence: u64,
}

impl TerminalBinding {
    /// Consumers can change only when a new generation starts.
    pub fn follows(self, previous: Option<Self>) -> bool {
        self.consumer != 0
            && self.generation != 0
            && self.sequence != 0
            && previous.is_none_or(|last| {
                self.generation > last.generation
                    || (self.generation == last.generation
                        && self.consumer == last.consumer
                        && self.sequence > last.sequence)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerminalState {
    GitObjectType { object_id_hex_len: u8 },
    FixtureBoolean,
    FixtureColour,
    FixtureText,
    Protected,
    Interpreter,
    Unknown,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "adapter", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerminalLaunch {
    GitObjectType {
        repository: git_workspace::WorkspaceIdentity,
        object_id_hex_len: u8,
    },
    DialogueFixture,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case", deny_unknown_fields)]
pub enum SandboxRequest {
    Configure {
        generation: u64,
        config: config::NativeSandboxConfig,
    },
    Execute {
        id: ExecutionId,
        plan: Box<ExecutionPlan>,
    },
    /// The provider must receive a per-job spawn endpoint before executing this plan.
    /// A provider without this extension rejects the request instead of launching it.
    ExecuteOnReady {
        id: ExecutionId,
        plan: Box<ExecutionPlan>,
    },
    /// Fixed Git invocation. Linux supplies `RecordKind::Workspace` before this frame.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    ExecuteGitObjectType {
        id: ExecutionId,
        root: PathBuf,
        identity: git_workspace::WorkspaceIdentity,
        repository: git_workspace::WorkspaceIdentity,
        object_id_hex_len: u8,
        timeout: Duration,
        expires_at: SystemTime,
        max_output_bytes: usize,
    },
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    ExecuteTerminal {
        id: ExecutionId,
        root: PathBuf,
        identity: git_workspace::WorkspaceIdentity,
        launch: TerminalLaunch,
        timeout: Duration,
        expires_at: SystemTime,
        max_output_bytes: usize,
    },
    TerminalWrite {
        id: ExecutionId,
        binding: TerminalBinding,
        frame: TerminalFrame,
    },
    TerminalInterrupt {
        id: ExecutionId,
        binding: TerminalBinding,
    },
    Stdin {
        id: ExecutionId,
        chunk: StreamChunk,
    },
    StdinEof {
        id: ExecutionId,
    },
    OutputCredit {
        id: ExecutionId,
        stream: OutputStream,
    },
    InputClosed {
        id: ExecutionId,
    },
    Cancel {
        id: ExecutionId,
    },
    Stop {
        generation: u64,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout_truncated_bytes: u64,
    pub stderr_truncated_bytes: u64,
    pub drain_incomplete: bool,
    pub duration_ms: u64,
    pub stopped: bool,
    pub spawned: bool,
    pub reaped: bool,
    pub error: Option<ExecutionFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeExecutionEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "mechanism",
    content = "state",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum NativeExecutionEvidence {
    LinuxLandlock(LandlockState),
    WindowsLauncherJobAssigned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LandlockState {
    Full,
    Partial,
    Unavailable,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecutionFailure {
    Disabled,
    BackendUnavailable { reason: String },
    CapabilityDenied { reason: String },
    ProfileGeneration { reason: String },
    Io { reason: String },
    Timeout { elapsed_ms: u64 },
    ExecutionFailed { reason: String },
    UnsupportedPolicy { feature: String, reason: String },
    Other { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationVersion {
    V1,
}

impl ObservationVersion {
    pub const V1_ENV_VALUE: &'static str = "1";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NativePreflight {
    pub platform: String,
    pub modes: Vec<ModePreflight>,
}

impl NativePreflight {
    pub fn blocked_by_fixed_policy(&self) -> bool {
        !self.modes.is_empty()
            && self.modes.iter().all(|entry| {
                matches!(
                    entry.outcome,
                    PreflightOutcome::Blocked(
                        PreflightBlocker::DenyReadGlobs
                            | PreflightBlocker::AppContainerDisabled
                            | PreflightBlocker::RestrictedTokenDisabled,
                    )
                )
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModePreflight {
    pub mode: ExecutionMode,
    pub outcome: PreflightOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "state",
    content = "reason",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PreflightOutcome {
    PreconditionsChecked,
    Blocked(PreflightBlocker),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreflightBlocker {
    BackendUnavailable,
    ManagedPrerequisites,
    FixedJsonlPrerequisites,
    GitObjectTypePrerequisites,
    DenyReadGlobs,
    AppContainerDisabled,
    RestrictedTokenDisabled,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum SandboxEvent {
    Hello {
        provider: String,
        protocol: u16,
        generation: u64,
        modes: Vec<ExecutionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observations: Option<ObservationVersion>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        terminal_adapters: Vec<capabilities::TerminalAdapter>,
    },
    TerminalState {
        id: ExecutionId,
        binding: TerminalBinding,
        state: TerminalState,
    },
    Configured {
        generation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        native: Option<NativePreflight>,
    },
    StdinCredit {
        id: ExecutionId,
    },
    LivePid {
        id: ExecutionId,
        pid: u32,
    },
    LiveOutput {
        id: ExecutionId,
        stream: OutputStream,
        chunk: StreamChunk,
    },
    Ready {
        id: ExecutionId,
        service_pid: Option<u32>,
    },
    InputRetired {
        id: ExecutionId,
    },
    Output {
        id: ExecutionId,
        stream: OutputStream,
        chunk: StreamChunk,
    },
    OutputEof {
        id: ExecutionId,
        stream: OutputStream,
    },
    ManagedReaped {
        id: ExecutionId,
        exit_code: Option<i32>,
    },
    Finished {
        id: ExecutionId,
        completion: Completion,
    },
    Stopped {
        generation: u64,
    },
}

pub fn execution_modes() -> &'static [ExecutionMode] {
    match std::env::consts::OS {
        "linux" => &[
            ExecutionMode::Foreground,
            ExecutionMode::ControlledShell,
            ExecutionMode::FixedJsonl,
            ExecutionMode::GitObjectType,
        ],
        "macos" => &[
            ExecutionMode::Foreground,
            ExecutionMode::ControlledShell,
            ExecutionMode::GitObjectType,
            ExecutionMode::Managed,
        ],
        "windows" => &[ExecutionMode::Foreground, ExecutionMode::ControlledShell],
        _ => &[],
    }
}

#[cfg(test)]
mod terminal_tests {
    use super::*;
    use capabilities::TerminalAdapter;
    use serde_json::json;

    #[test]
    fn old_hello_has_no_terminal_adapters() {
        let hello = json!({"event":"hello","provider":PROVIDER_ID,"protocol":PROTOCOL_VERSION,
            "generation":3,"modes":["git_object_type"]});
        let SandboxEvent::Hello {
            terminal_adapters, ..
        } = serde_json::from_value(hello.clone()).unwrap()
        else {
            panic!()
        };
        assert!(terminal_adapters.is_empty());
        let mut offered = hello.clone();
        offered["terminal_adapters"] = json!(["git_object_type"]);
        let SandboxEvent::Hello {
            terminal_adapters, ..
        } = serde_json::from_value(offered).unwrap()
        else {
            panic!()
        };
        assert_eq!(terminal_adapters, [TerminalAdapter::GitObjectType]);
    }

    #[test]
    fn terminal_questions_require_a_live_consumer_and_strict_order() {
        let first = TerminalBinding {
            consumer: 2,
            generation: 3,
            sequence: 4,
        };
        assert!(first.follows(None));
        assert!(!first.follows(Some(first)));
        for next in [
            TerminalBinding {
                consumer: 0,
                ..first
            },
            TerminalBinding {
                generation: 0,
                ..first
            },
            TerminalBinding {
                sequence: 0,
                ..first
            },
        ] {
            assert!(!next.follows(None));
        }
        let next = TerminalBinding {
            sequence: 5,
            ..first
        };
        assert!(next.follows(Some(first)));
        assert!(!first.follows(Some(next)));
        assert!(!TerminalBinding {
            consumer: 7,
            ..next
        }
        .follows(Some(first)));
        let switched = TerminalBinding {
            consumer: 7,
            generation: 4,
            sequence: 1,
        };
        assert!(switched.follows(Some(first)));
        assert!(!first.follows(Some(switched)));
    }

    #[test]
    fn terminal_frames_are_private_and_revalidated_on_receipt() {
        let id = ExecutionId {
            generation: 3,
            sequence: 7,
        };
        let binding = TerminalBinding {
            consumer: 2,
            generation: 8,
            sequence: 1,
        };
        let request = SandboxRequest::TerminalWrite {
            id,
            binding,
            frame: TerminalFrame::parse("CANARY\n").unwrap(),
        };
        assert!(!format!("{request:?}").contains("CANARY"));
        let mut wire = serde_json::to_value(request).unwrap();
        let SandboxRequest::TerminalWrite {
            id: received,
            binding: token,
            frame,
        } = serde_json::from_value(wire.clone()).unwrap()
        else {
            panic!()
        };
        assert_eq!((received, token), (id, binding));
        assert_eq!(frame.as_bytes(), b"CANARY\n");
        for invalid in [
            json!(""),
            json!("a\nb"),
            json!("\u{3}"),
            json!("界".repeat(1366)),
            json!([65]),
        ] {
            wire["frame"] = invalid;
            assert!(serde_json::from_value::<SandboxRequest>(wire.clone()).is_err());
        }
        let event = SandboxEvent::TerminalState {
            id,
            binding,
            state: TerminalState::Protected,
        };
        let mut wire = serde_json::to_value(event).unwrap();
        assert!(matches!(
            serde_json::from_value::<SandboxEvent>(wire.clone()),
            Ok(SandboxEvent::TerminalState {
                state: TerminalState::Protected,
                ..
            })
        ));
        wire["binding"].as_object_mut().unwrap().remove("sequence");
        assert!(serde_json::from_value::<SandboxEvent>(wire).is_err());
    }
}
