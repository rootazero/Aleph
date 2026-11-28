//! Private v1 contract between Core and its terminal provider process.
//!
//! The process owners check the handshake, generation, and pending request IDs.
//! The types describe the messages that cross the pipe.

use crate::capability::{PtySpawnParams, MAX_PTY_INPUT_BYTES};
use crate::pty::{
    PtyAttachResponse, PtyHistoryRequest, PtyHistoryResponse, PtyScreenFrame, PtySpawnResponse,
};
use serde::{Deserialize, Serialize};

mod bounded;
use bounded::{text, ID, JOURNAL_TEXT, LABEL};

pub const TERMINAL_PROVIDER_PROTOCOL: u16 = 1;

/// Largest private JSON string value, before escaping. A journal can contain
/// the whole visible grid and row separators.
pub const MAX_TERMINAL_PROVIDER_STRING_BYTES: usize = JOURNAL_TEXT;
pub const MAX_TERMINAL_PROVIDER_SESSION_ID_BYTES: usize = ID;
pub const MAX_TERMINAL_PROVIDER_LABEL_BYTES: usize = LABEL;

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
        #[serde(deserialize_with = "text::<_, MAX_PTY_INPUT_BYTES>")]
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
    History(#[serde(deserialize_with = "bounded::HistoryRequest::deserialize")] PtyHistoryRequest),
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSpawn {
    /// Allocated by Core before submitting the request.
    #[serde(deserialize_with = "text::<_, ID>")]
    pub session_id: String,
    #[serde(deserialize_with = "bounded::SpawnParams::deserialize")]
    pub params: PtySpawnParams,
    pub scrollback_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderReply {
    Spawn {
        #[serde(deserialize_with = "bounded::SpawnReply::deserialize")]
        terminal: PtySpawnResponse,
        pid: Option<u32>,
    },
    Input,
    Resize,
    Snapshot(#[serde(deserialize_with = "bounded::Snapshot::deserialize")] PtyAttachResponse),
    History(#[serde(deserialize_with = "bounded::History::deserialize")] PtyHistoryResponse),
    Close {
        /// Visible text captured for Core's process journal.
        #[serde(deserialize_with = "text::<_, JOURNAL_TEXT>")]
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
        #[serde(deserialize_with = "text::<_, JOURNAL_TEXT>")]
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
