//! Private, versioned pipe protocol shared by the Gateway and Feishu companion.
pub mod config;
mod duplex;

pub use duplex::{CallError, Duplex, Incoming, Responder, Role, WriteAdmission, APPLICATION_SLOTS};

use aleph_slot_api::channel::{InboundMessage, OutboundMessage};
use config::{FeishuActivation, FeishuConfigShape};
use serde::{Deserialize, Serialize};
use std::{io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

pub const PROTOCOL_VERSION: u16 = 4;
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
pub const DELIVERY_TIMEOUT: Duration = Duration::from_secs(15);
pub const FRAME_LIMIT: usize = 256 * 1024;
pub const HANDSHAKE_LIMIT: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compatibility {
    pub protocol: u16,
    pub os: String,
    pub arch: String,
}

impl Compatibility {
    pub fn local() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingId(pub Uuid);

impl BindingId {
    pub fn fresh() -> Self {
        Self(Uuid::new_v4())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestId(pub u64);

#[derive(Serialize, Deserialize)]
pub struct Frame {
    pub binding: BindingId,
    pub generation: Option<u64>,
    pub id: RequestId,
    pub body: FrameBody,
}

#[derive(Serialize, Deserialize)]
pub enum FrameBody {
    CoreRequest(CoreRequest),
    ProviderRequest(ProviderRequest),
    CoreReply(CoreReply),
    ProviderReply(ProviderReply),
    ProviderNotice(ProviderNotice),
}

#[derive(Serialize, Deserialize)]
pub enum CoreRequest {
    Preflight {
        compatibility: Compatibility,
        shape: FeishuConfigShape,
    },
    Activate(FeishuActivation),
    Send(FeishuSend),
    OpenStream {
        stream: StreamId,
        target: BoundReplyTargetWire,
    },
    Snapshot {
        stream: StreamId,
        text: String,
    },
    Settle {
        stream: StreamId,
        text: String,
    },
    Stop,
}

#[derive(Serialize, Deserialize)]
pub struct FeishuSend {
    pub message: OutboundMessage,
    pub attachment: Option<StagedAttachment>,
}

#[derive(Serialize, Deserialize)]
pub struct StagedAttachment {
    pub id: Uuid,
    pub size: u64,
    pub mime_type: String,
    pub filename: String,
}

#[derive(Serialize, Deserialize)]
pub enum ProviderRequest {
    AdmitInbound(Box<InboundMessage>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderNotice {
    Health(Health),
}

/// A closed vocabulary prevents credentials or platform text entering health.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Health {
    Connecting,
    Ready,
    Reconnecting,
    Degraded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundReplyTargetWire {
    pub conversation_id: String,
    pub reply_to: Option<String>,
    pub inbound_message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamTextOutcomeWire {
    CardAbsent,
    CardConfirmed,
    CardIncomplete,
    UnknownOutcome,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamCleanupOutcomeWire {
    Complete,
    Failed,
    NotRequired,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSettlementWire {
    pub text: StreamTextOutcomeWire,
    pub cleanup: StreamCleanupOutcomeWire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    DefinitelyUnsent,
    HttpForbidden,
    /// The platform explicitly rejected the operation before any visible message effect.
    RateLimited {
        retry_after_secs: u64,
    },
    Confirmed {
        message_id: Option<String>,
    },
    UnknownOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Admission {
    Accepted,
    Duplicate,
    Retry,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreReply {
    Admission(Admission),
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderReply {
    Preflight(Compatibility),
    Activated,
    Sent(Effect),
    Opened(Effect),
    Snapshot(Effect),
    Settled(StreamSettlementWire),
    Stopped,
    Rejected,
    Busy,
}

pub async fn read_frame(reader: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<Frame> {
    let length = reader.read_u32().await? as usize;
    if length == 0 || length > limit.min(FRAME_LIMIT) {
        return Err(invalid_frame());
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_frame())
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &Frame,
    limit: usize,
) -> io::Result<()> {
    let bytes = encode(frame, limit)?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

fn encode(frame: &Frame, limit: usize) -> io::Result<Vec<u8>> {
    struct BoundedBuffer {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl io::Write for BoundedBuffer {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            if input.len() > self.limit - self.bytes.len() {
                return Err(invalid_frame());
            }
            self.bytes.extend_from_slice(input);
            Ok(input.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut output = BoundedBuffer {
        bytes: vec![0; 4],
        limit: limit.min(FRAME_LIMIT) + 4,
    };
    serde_json::to_writer(&mut output, frame).map_err(|_| invalid_frame())?;
    let length = (output.bytes.len() - 4) as u32;
    output.bytes[..4].copy_from_slice(&length.to_be_bytes());
    Ok(output.bytes)
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Feishu IPC frame")
}
