use aleph_protocol::browser_live::{
    ViewerServerMessage, VIEWER_WS_FRAME_HEADER_MAX_BYTES, VIEWER_WS_FRAME_PAYLOAD_MAX_BYTES,
};
use serde::de::DeserializeOwned;

use super::session::ViewerEndpoints;

/// Budget for one consume / exchange round trip (request + body read).
pub const REQUEST_TIMEOUT_MS: u32 = 10_000;

/// Upper bound on a consume / exchange reply body.
pub const RESPONSE_MAX_BYTES: usize = 1024 * 1024;

/// Upper bound on one binary socket message: the 8-byte length prefix, the
/// largest header and the largest JPEG payload the wire format allows.
pub const BINARY_MESSAGE_MAX_BYTES: usize =
    8 + VIEWER_WS_FRAME_HEADER_MAX_BYTES + VIEWER_WS_FRAME_PAYLOAD_MAX_BYTES;

/// Upper bound on one post-auth text message (`ViewerServerMessage`).
pub const TEXT_MESSAGE_MAX_BYTES: usize = 256 * 1024;

/// Why a consume / exchange step failed. Payload-free by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepError {
    /// Could not reach the gateway, or it did not answer in time.
    Network,
    /// The gateway refused the request (`4xx`): bad / expired / reused link.
    Status4xx,
    /// The gateway answered with a non-success, non-`4xx` status.
    ServerStatus,
    /// The reply body exceeded [`RESPONSE_MAX_BYTES`].
    TooLarge,
    /// The reply was not exactly the expected protocol struct.
    Decode,
}

/// How a failed step is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// The link itself is unusable: shown as the invalid-link notice.
    InvalidLink,
    /// The transport failed: shown as the fixed failure notice.
    Failed,
}

impl StepError {
    /// A refused or malformed exchange means the link / reply is invalid; an
    /// unreachable or erroring gateway is a transport failure.
    #[must_use]
    pub fn outcome(self) -> StepOutcome {
        match self {
            Self::Status4xx | Self::TooLarge | Self::Decode => StepOutcome::InvalidLink,
            Self::Network | Self::ServerStatus => StepOutcome::Failed,
        }
    }
}

/// Map an HTTP status to success or a [`StepError`].
pub fn classify_status(status: u16) -> Result<(), StepError> {
    match status {
        200..=299 => Ok(()),
        400..=499 => Err(StepError::Status4xx),
        _ => Err(StepError::ServerStatus),
    }
}

/// Decode a reply body as exactly `T` (the protocol structs deny unknown
/// fields). The decoder's error text is dropped: it can quote the input.
pub fn decode_response<T: DeserializeOwned>(text: &str) -> Result<T, StepError> {
    if text.len() > RESPONSE_MAX_BYTES {
        return Err(StepError::TooLarge);
    }
    serde_json::from_str(text).map_err(|_| StepError::Decode)
}

/// The socket URL to dial, or `None` if it is not exactly the endpoint
/// re-derived from the page origin. Defence in depth over the session, which
/// already pins `ws_path`: a mismatch here means the session's endpoints were
/// not built from this origin.
#[must_use]
pub fn ws_target(endpoints: &ViewerEndpoints, page_origin: &str) -> Option<String> {
    ViewerEndpoints::from_origin(page_origin)
        .ok()
        .filter(|derived| derived == endpoints)
        .map(|derived| derived.ws_url().to_owned())
}

/// Whether a binary message is within the wire format's absolute ceiling.
#[must_use]
pub fn binary_len_ok(len: usize) -> bool {
    len > 0 && len <= BINARY_MESSAGE_MAX_BYTES
}

/// What a post-auth text message means for the transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAction {
    /// A well-formed server message the read-only viewer does not render.
    Ignore,
    /// The server said the viewer is closed: end with the closed notice.
    Closed,
    /// A server error, an oversize message or something undecodable: end with
    /// the failure notice (fail closed).
    Failed,
}

/// Classify one post-auth text message. Nothing from it is kept or shown.
#[must_use]
pub fn classify_text(text: &str) -> TextAction {
    if text.len() > TEXT_MESSAGE_MAX_BYTES {
        return TextAction::Failed;
    }
    match serde_json::from_str::<ViewerServerMessage>(text) {
        Ok(ViewerServerMessage::Closed { .. }) => TextAction::Closed,
        Ok(ViewerServerMessage::Error { .. }) | Err(_) => TextAction::Failed,
        Ok(_) => TextAction::Ignore,
    }
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `data:image/jpeg;base64,...` for session-accepted JPEG bytes.
#[must_use]
pub fn jpeg_data_url(jpeg: &[u8]) -> String {
    const PREFIX: &str = "data:image/jpeg;base64,";
    let mut out = String::with_capacity(PREFIX.len() + jpeg.len().div_ceil(3) * 4);
    out.push_str(PREFIX);
    for chunk in jpeg.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        let sextet = |shift: u32| char::from(BASE64_ALPHABET[((n >> shift) & 0x3f) as usize]);
        out.push(sextet(18));
        out.push(sextet(12));
        out.push(if chunk.len() > 1 { sextet(6) } else { '=' });
        out.push(if chunk.len() > 2 { sextet(0) } else { '=' });
    }
    out
}
