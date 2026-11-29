//! Private v1 contract between Core and its terminal provider process.
//!
//! The process owners check the handshake, generation, and pending request IDs.
//! The types describe the messages that cross the pipe.

use crate::capability::{PtySpawnParams, MAX_PTY_INPUT_BYTES};
use crate::pty::{
    default_history_limit, PtyAttachResponse, PtyHistoryError, PtyHistoryRequest,
    PtyHistoryResponse, PtyScreenFrame, PtySpawnResponse,
};
use serde::{Deserialize, Serialize};

mod bounded;
use bounded::{text, Text, ID, JOURNAL_TEXT, LABEL};
mod long_text;
mod spawn_text;

pub const TERMINAL_PROVIDER_PROTOCOL: u16 = 1;

/// The owned Unix guardian observed an executor signal and verified managed cleanup.
/// Its ordinary failure code is reserved for unconfirmed cleanup and startup errors.
pub const UNIX_GUARDIAN_RECLAIMED_EXECUTOR_CRASH: u8 = 72;

/// Largest private JSON string value, before escaping. A journal can contain
/// the whole visible grid and row separators.
pub const MAX_TERMINAL_PROVIDER_STRING_BYTES: usize = JOURNAL_TEXT;
pub const MAX_TERMINAL_PROVIDER_SESSION_ID_BYTES: usize = ID;
pub const MAX_TERMINAL_PROVIDER_LABEL_BYTES: usize = LABEL;

/// Bound JSON parser scratch and errors, including values at the wrong field.
/// Longer text fields use arrays of short strings on the private wire.
pub const MAX_TERMINAL_PROVIDER_JSON_STRING_BYTES: usize = 6 * LABEL;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Generation(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HostFrame {
    Hello {
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
    },
    Request {
        generation: Generation,
        id: RequestId,
        request: ProviderRequest,
    },
    Stop {
        generation: Generation,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderFrame {
    Hello {
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
        #[serde(deserialize_with = "text::<_, LABEL>")]
        revision: String,
        #[serde(deserialize_with = "bounded::operations")]
        operations: Vec<ProviderOperation>,
    },
    Response {
        generation: Generation,
        id: RequestId,
        result: Result<ProviderReply, ProviderFailure>,
    },
    Event {
        generation: Generation,
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
        event: ProviderEvent,
    },
    /// Acknowledges that the provider has finished cleanup for this generation.
    Stopped { generation: Generation },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderOperation {
    Spawn,
    Input,
    Resize,
    Snapshot,
    History,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderRequest {
    Spawn(TerminalSpawn),
    Input {
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
        #[serde(with = "long_text::Chunks::<MAX_PTY_INPUT_BYTES>")]
        data: String,
        base64: bool,
    },
    Resize {
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
        rows: u16,
        cols: u16,
    },
    Snapshot {
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
    },
    History(TerminalHistory),
    Close {
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
    },
}

impl ProviderRequest {
    pub fn operation(&self) -> ProviderOperation {
        match self {
            Self::Spawn(..) => ProviderOperation::Spawn,
            Self::Input { .. } => ProviderOperation::Input,
            Self::Resize { .. } => ProviderOperation::Resize,
            Self::Snapshot { .. } => ProviderOperation::Snapshot,
            Self::History(..) => ProviderOperation::History,
            Self::Close { .. } => ProviderOperation::Close,
        }
    }
}

/// Check the private Spawn payload before starting a companion.
pub fn validate_spawn_params(params: &PtySpawnParams) -> Result<(), &'static str> {
    bounded::validate_spawn_params(params)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSpawn {
    /// Allocated by Core before submitting the request.
    #[serde(deserialize_with = "text::<_, ID>")]
    pub session_id: String,
    #[serde(with = "bounded::SpawnParams")]
    pub params: PtySpawnParams,
    pub scrollback_lines: u32,
}

/// History's private, numeric cursor preserves equivalent public decimal strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalHistory {
    #[serde(deserialize_with = "text::<_, ID>")]
    pub session_id: String,
    pub before: Option<u64>,
    #[serde(default = "default_history_limit")]
    pub limit: u16,
}

impl TryFrom<PtyHistoryRequest> for TerminalHistory {
    type Error = PtyHistoryError;

    fn try_from(request: PtyHistoryRequest) -> Result<Self, Self::Error> {
        let before = request.validate()?;
        Ok(Self {
            session_id: request.session_id,
            before,
            limit: request.limit,
        })
    }
}

impl From<TerminalHistory> for PtyHistoryRequest {
    fn from(request: TerminalHistory) -> Self {
        Self {
            session_id: request.session_id,
            before: request.before.map(|cursor| cursor.to_string()),
            limit: request.limit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderReply {
    Spawn {
        #[serde(with = "bounded::SpawnReply")]
        terminal: PtySpawnResponse,
        pid: Option<u32>,
    },
    Input,
    Resize,
    Snapshot(#[serde(deserialize_with = "bounded::Snapshot::deserialize")] PtyAttachResponse),
    History(#[serde(deserialize_with = "bounded::History::deserialize")] PtyHistoryResponse),
    Close {
        /// Visible text captured for Core's process journal.
        #[serde(with = "long_text::Chunks::<JOURNAL_TEXT>")]
        screen: String,
    },
}

impl ProviderReply {
    pub fn operation(&self) -> ProviderOperation {
        match self {
            Self::Spawn { .. } => ProviderOperation::Spawn,
            Self::Input => ProviderOperation::Input,
            Self::Resize => ProviderOperation::Resize,
            Self::Snapshot(..) => ProviderOperation::Snapshot,
            Self::History(..) => ProviderOperation::History,
            Self::Close { .. } => ProviderOperation::Close,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderEvent {
    Screen(#[serde(deserialize_with = "bounded::ScreenFrame::deserialize")] PtyScreenFrame),
    Exit {
        exit_code: Option<u32>,
        /// Visible text captured for Core's process journal.
        #[serde(with = "long_text::Chunks::<JOURNAL_TEXT>")]
        screen: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderFailure {
    WrongRevision {
        #[serde(deserialize_with = "text::<_, LABEL>")]
        expected: String,
        #[serde(deserialize_with = "text::<_, LABEL>")]
        received: String,
    },
    WrongProtocol {
        expected: u16,
        received: u16,
    },
    StaleGeneration {
        expected: Generation,
        received: Generation,
    },
    UnknownSession {
        #[serde(deserialize_with = "text::<_, ID>")]
        session_id: String,
    },
    InvalidRequest {
        #[serde(deserialize_with = "text::<_, LABEL>")]
        message: String,
    },
    NativeFailure {
        #[serde(deserialize_with = "text::<_, LABEL>")]
        message: String,
    },
    CleanupFailure {
        #[serde(deserialize_with = "text::<_, LABEL>")]
        message: String,
    },
}

#[cfg(test)]
mod tests;
