//! Private wire contract between Core and its owned Computer Use process.

use std::io::{self, Write};

use aleph_protocol::desktop_bridge::methods::{ax, perm};
use aleph_protocol::framing::{
    decode_header, encode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::screen_types::{ScreenRecordConfig, ScreenRecordResult};
use crate::system_types::{AppInfo, ClipboardContent, DesktopProcessIdentity};
use crate::{
    DesktopError, DisplayInfo, MouseButton, OcrResult, PressAction, ScreenRegion, Screenshot,
    WindowInfo, WindowShot,
};

pub const COMPUTER_USE_PROVIDER_PROTOCOL: u16 = 1;
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const RESPONSE_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderIdentity {
    pub protocol: u16,
    pub revision: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub screen: bool,
    pub system: bool,
    pub accessibility: bool,
    pub permissions: bool,
    pub targeted_input: bool,
    pub escape_monitor: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ProviderFrame {
    Hello {
        identity: ProviderIdentity,
    },
    Ready {
        identity: ProviderIdentity,
        capabilities: ProviderCapabilities,
    },
    Request {
        request: Box<ProviderRequest>,
    },
    Preflight {
        call_id: u64,
    },
    Commit {
        call_id: u64,
        permit: bool,
    },
    ResponseChunk {
        call_id: u64,
        offset: usize,
        data: String,
        last: bool,
    },
    Escape {
        sequence: u64,
    },
    Shutdown,
    Retired {
        release_error: Option<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProviderRequest {
    pub call_id: u64,
    pub generation: u64,
    pub session: Option<String>,
    pub operation: ProviderOperation,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", content = "parameters", rename_all = "snake_case")]
pub enum ProviderOperation {
    Screenshot(Option<ScreenRegion>),
    ScreenshotDisplay {
        display_id: u32,
        region: Option<ScreenRegion>,
    },
    ScreenshotWindow {
        window_id: u64,
        show_cursor: bool,
    },
    ScreenshotOwnedWindow {
        window_id: u64,
        pid: i32,
    },
    Ocr {
        image_base64: Option<String>,
    },
    WindowList,
    DisplayList,
    CursorPosition,
    FocusWindow(u64),
    MoveWindow {
        window_id: u64,
        x: i32,
        y: i32,
    },
    ResizeWindow {
        window_id: u64,
        width: u32,
        height: u32,
    },
    LaunchApp(String),
    QuitApp(String),
    RestartApp(String),
    OpenPath(String),
    ListRunningApps,
    ProcessIdentity(i32),
    ScreenRecord(ScreenRecordConfig),
    Click {
        pid: Option<i32>,
        x: f64,
        y: f64,
        button: MouseButton,
        double: bool,
    },
    Hover {
        pid: Option<i32>,
        x: f64,
        y: f64,
    },
    Drag {
        pid: Option<i32>,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        duration_ms: Option<u64>,
    },
    Scroll {
        point: Option<TargetPoint>,
        direction: String,
        amount: i32,
    },
    TypeText {
        pid: Option<i32>,
        text: String,
    },
    KeyCombo {
        pid: Option<i32>,
        modifiers: Vec<String>,
        key: String,
    },
    KeyButton {
        pid: Option<i32>,
        keys: Vec<String>,
        action: PressAction,
    },
    MouseButton {
        pid: Option<i32>,
        x: f64,
        y: f64,
        button: MouseButton,
        action: PressAction,
    },
    ScreenClipboardRead,
    SystemClipboardRead,
    ScreenClipboardWrite(String),
    ReleaseInputs {
        session: Option<String>,
    },
    CheckPermission(perm::PermissionKind),
    QueryFocused(ax::QueryFocusedParams),
    QueryTree(ax::QueryTreeParams),
    QueryByRole(ax::QueryByRoleParams),
    QueryWindow {
        pid: i32,
        window_id: u64,
        limits: ax::QueryTreeParams,
    },
    SnapshotReferences(ax::AxSnapshotRequest),
    ActOnReference {
        request: ax::AxReferenceAction,
        target: Option<DesktopProcessIdentity>,
    },
    SetValue(ax::SetValueParams),
    PerformAction(ax::PerformActionParams),
}

impl ProviderOperation {
    pub fn requires_commit(&self) -> bool {
        use ProviderOperation::*;
        match self {
            Screenshot(_)
            | ScreenshotDisplay { .. }
            | ScreenshotWindow { .. }
            | ScreenshotOwnedWindow { .. }
            | Ocr { .. }
            | WindowList
            | DisplayList
            | CursorPosition
            | ListRunningApps
            | ProcessIdentity(_)
            | ScreenClipboardRead
            | SystemClipboardRead
            | ReleaseInputs { .. }
            | CheckPermission(_)
            | QueryFocused(_)
            | QueryTree(_)
            | QueryByRole(_)
            | QueryWindow { .. }
            | SnapshotReferences(_) => false,
            FocusWindow(_)
            | MoveWindow { .. }
            | ResizeWindow { .. }
            | LaunchApp(_)
            | QuitApp(_)
            | RestartApp(_)
            | OpenPath(_)
            | ScreenRecord(_)
            | Click { .. }
            | Hover { .. }
            | Drag { .. }
            | Scroll { .. }
            | TypeText { .. }
            | KeyCombo { .. }
            | KeyButton { .. }
            | MouseButton { .. }
            | ScreenClipboardWrite(_)
            | ActOnReference { .. }
            | SetValue(_)
            | PerformAction(_) => true,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TargetPoint {
    pub pid: i32,
    pub x: f64,
    pub y: f64,
}

pub type ProviderResponse = Result<OperationResult, DesktopError>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", content = "value", rename_all = "snake_case")]
pub enum OperationResult {
    Unit,
    Screenshot(Screenshot),
    WindowShot(WindowShot),
    Ocr(OcrResult),
    Windows(Vec<WindowInfo>),
    Displays(Vec<DisplayInfo>),
    CursorPosition((f64, f64)),
    RunningApps(Vec<AppInfo>),
    ProcessIdentity(Option<DesktopProcessIdentity>),
    ScreenRecording(ScreenRecordResult),
    ClipboardText(String),
    Clipboard(ClipboardContent),
    Permission(perm::PermissionStatus),
    Focused(Option<ax::AxElement>),
    Tree(ax::QueryResult),
    ByRole(ax::QueryListResult),
    WindowObservation(ax::AxWindowObservation),
    References(ax::AxReferenceSnapshot),
    Action(ax::AxActionResult),
}

pub async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<ProviderFrame> {
    let mut header = [0; HEADER_BYTES];
    reader.read_exact(&mut header).await?;
    let len = decode_header(header, DEFAULT_MAX_PAYLOAD_BYTES)
        .map_err(|error| invalid_data(format!("invalid Computer Use frame header: {error:?}")))?;
    let mut payload = vec![0; len as usize];
    reader.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload).map_err(io::Error::other)
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &ProviderFrame,
) -> io::Result<()> {
    let body = encode_bounded(frame, DEFAULT_MAX_PAYLOAD_BYTES as usize)?;
    let header = encode_header(body.len(), DEFAULT_MAX_PAYLOAD_BYTES)
        .map_err(|error| invalid_data(format!("invalid Computer Use frame length: {error:?}")))?;
    writer.write_all(&header).await?;
    writer.write_all(&body).await?;
    writer.flush().await
}

/// Use the same response path for all sizes. A frame holds at most one chunk.
pub async fn write_response(
    writer: &mut (impl AsyncWrite + Unpin),
    call_id: u64,
    response: &ProviderResponse,
) -> io::Result<()> {
    let payload = String::from_utf8(encode_bounded(response, MAX_RESPONSE_BYTES)?)
        .map_err(io::Error::other)?;
    let mut offset = 0;
    while offset < payload.len() {
        let mut end = (offset + RESPONSE_CHUNK_BYTES).min(payload.len());
        while !payload.is_char_boundary(end) {
            end -= 1;
        }
        write_frame(
            writer,
            &ProviderFrame::ResponseChunk {
                call_id,
                offset,
                data: payload[offset..end].to_owned(),
                last: end == payload.len(),
            },
        )
        .await?;
        offset = end;
    }
    Ok(())
}

#[derive(Default)]
pub struct ResponseBuffer {
    bytes: Vec<u8>,
}

impl ResponseBuffer {
    /// The caller checks the chunk's call id before appending it.
    pub fn push(
        &mut self,
        offset: usize,
        data: String,
        last: bool,
    ) -> io::Result<Option<ProviderResponse>> {
        if offset != self.bytes.len()
            || data.is_empty()
            || data.len() > RESPONSE_CHUNK_BYTES
            || data.len() > MAX_RESPONSE_BYTES - self.bytes.len()
        {
            return Err(invalid_data("invalid Computer Use response chunk"));
        }
        self.bytes.extend_from_slice(data.as_bytes());
        if last {
            serde_json::from_slice(&self.bytes)
                .map(Some)
                .map_err(io::Error::other)
        } else {
            Ok(None)
        }
    }
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn encode_bounded(value: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    struct BoundedPayload {
        bytes: Vec<u8>,
        limit: usize,
    }

    impl Write for BoundedPayload {
        fn write(&mut self, part: &[u8]) -> io::Result<usize> {
            if part.len() > self.limit - self.bytes.len() {
                return Err(invalid_data("Computer Use payload exceeds its size limit"));
            }
            self.bytes.extend_from_slice(part);
            Ok(part.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut payload = BoundedPayload {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut payload, value).map_err(io::Error::other)?;
    Ok(payload.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn computer_use_transport_rejects_oversize_header_before_reading_body() {
        let header = (DEFAULT_MAX_PAYLOAD_BYTES + 1).to_be_bytes();
        let mut input = header.as_slice();
        assert_eq!(
            read_frame(&mut input).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(input.is_empty());
    }

    #[test]
    fn computer_use_transport_rejects_invalid_response_chunk_offsets() {
        let mut response = ResponseBuffer::default();
        assert!(response.push(0, "first".into(), false).unwrap().is_none());
        assert_eq!(
            response
                .push(0, "duplicate".into(), false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
