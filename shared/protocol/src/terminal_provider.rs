//! Private v1 contract between Core and its terminal provider process.
//!
//! The process owners check the handshake, generation, and pending request IDs.
//! The types describe the messages that cross the pipe.

use crate::capability::PtySpawnParams;
use crate::pty::{
    PtyAttachResponse, PtyHistoryRequest, PtyHistoryResponse, PtyScreenFrame, PtySpawnResponse,
};
use serde::{Deserialize, Serialize};

pub const TERMINAL_PROVIDER_PROTOCOL: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Generation(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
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
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderFrame {
    Hello {
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
        revision: String,
        operations: Vec<ProviderOperation>,
    },
    Response {
        generation: Generation,
        id: RequestId,
        result: Result<ProviderReply, ProviderFailure>,
    },
    Event {
        generation: Generation,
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
        session_id: String,
        data: String,
        base64: bool,
    },
    Resize {
        session_id: String,
        rows: u16,
        cols: u16,
    },
    Snapshot {
        session_id: String,
    },
    History(PtyHistoryRequest),
    Close {
        session_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSpawn {
    /// Allocated by Core before submitting the request.
    pub session_id: String,
    pub params: PtySpawnParams,
    pub scrollback_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderReply {
    Spawn {
        terminal: PtySpawnResponse,
        pid: Option<u32>,
    },
    Input,
    Resize,
    Snapshot(PtyAttachResponse),
    History(PtyHistoryResponse),
    Close {
        /// Visible text captured for Core's process journal.
        screen: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderEvent {
    Screen(PtyScreenFrame),
    Exit {
        exit_code: Option<u32>,
        /// Visible text captured for Core's process journal.
        screen: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderFailure {
    WrongRevision {
        expected: String,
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
        session_id: String,
    },
    InvalidRequest {
        message: String,
    },
    NativeFailure {
        message: String,
    },
    CleanupFailure {
        message: String,
    },
}

#[cfg(test)]
mod tests;
