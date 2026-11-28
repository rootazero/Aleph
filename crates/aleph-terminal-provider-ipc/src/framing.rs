use std::io;

use aleph_protocol::framing::{
    decode_header, encode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES,
};
use aleph_protocol::terminal_provider::MAX_TERMINAL_PROVIDER_STRING_BYTES;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum serialized logical message, including envelope fields of the typed message.
/// Fits a 1000 × 1000 one-run-per-cell snapshot and the 64 MiB legacy WebSocket ingress.
pub const MAX_MESSAGE_BYTES: usize = 80 * 1024 * 1024;

const FRAME_LIMIT: usize = DEFAULT_MAX_PAYLOAD_BYTES as usize;
const MESSAGE_PREFIX: &[u8] = b"{\"message\":";
const MESSAGE_SUFFIX: &[u8] = b"}";
const SINGLE_MESSAGE_LIMIT: usize = FRAME_LIMIT - MESSAGE_PREFIX.len() - MESSAGE_SUFFIX.len();
// Leave space for the quotes around a padded base64 string; use a multiple of three.
const CHUNK_BYTES: usize = ((FRAME_LIMIT - 2) / 4) * 3;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireFrame<T> {
    Message(T),
    Chunked(usize),
}

/// Read one logical frame. EOF before a new header is clean; EOF anywhere inside a
/// logical message is fatal. Any framing or JSON error ends the connection.
///
/// The reader task owns the pipe and drives this future to completion for each
/// message. Cancelling a pending read may consume a partial frame. Only cancel
/// when discarding the whole pipe; never restart on the same stream after cancellation.
pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    let Some(len) = read_frame_len(reader).await? else {
        return Ok(None);
    };
    let mut payload = vec![0; len];
    reader.read_exact(&mut payload).await?;
    match serde_json::from_slice::<WireFrame<T>>(&payload).map_err(invalid_data)? {
        WireFrame::Message(message) => Ok(Some(message)),
        WireFrame::Chunked(total) => {
            if !(SINGLE_MESSAGE_LIMIT + 1..=MAX_MESSAGE_BYTES).contains(&total) {
                return Err(invalid_data(
                    "invalid terminal provider chunk aggregate length",
                ));
            }
            drop(payload);
            let payload = read_chunks(reader, total).await?;
            validate_string_tokens(&payload).map_err(invalid_data)?;
            serde_json::from_slice(&payload)
                .map(Some)
                .map_err(invalid_data)
        }
    }
}

// serde_json can allocate scratch while unescaping before calling a string
// visitor. Cap every token's encoded bytes first, including malformed tokens.
fn validate_string_tokens(payload: &[u8]) -> Result<(), &'static str> {
    const MAX_ENCODED: usize = 6 * MAX_TERMINAL_PROVIDER_STRING_BYTES;
    if payload.len() <= MAX_ENCODED {
        return Ok(());
    }
    let mut start = None;
    let mut escaped = false;
    for (i, &byte) in payload.iter().enumerate() {
        match start {
            None if byte == b'"' => start = Some(i),
            Some(from) => {
                if i - from > MAX_ENCODED + 1 {
                    return Err("terminal provider JSON string token exceeds encoded limit");
                }
                if escaped {
                    escaped = false;
                } else if byte == b'"' {
                    start = None;
                } else if byte == b'\\' {
                    escaped = true;
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Write and flush one logical frame. A chunked message occupies consecutive
/// physical frames on the sole writer. If a write fails or is cancelled, drop
/// the stream because the peer may have received only a prefix of the message.
pub async fn write_frame<T: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &T,
) -> io::Result<()> {
    let payload = EncodedFrame::new(frame, MAX_MESSAGE_BYTES)?;
    payload.write_to(writer).await
}

/// A logical frame owns only serialized bytes. The scheduler charges its
/// capacity before enqueue and retains that charge through flush.
pub(crate) struct EncodedFrame(Vec<u8>);

impl EncodedFrame {
    pub(crate) fn new(frame: &impl Serialize, limit: usize) -> io::Result<Self> {
        let mut payload = MessageBytes {
            bytes: Vec::new(),
            limit,
        };
        serde_json::to_writer(&mut payload, frame)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        validate_string_tokens(&payload.bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Ok(Self(payload.bytes))
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.capacity()
    }

    pub(crate) async fn write_to(&self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        let payload = &self.0;
        if payload.len() <= SINGLE_MESSAGE_LIMIT {
            let len = MESSAGE_PREFIX.len() + payload.len() + MESSAGE_SUFFIX.len();
            write_header(writer, len).await?;
            writer.write_all(MESSAGE_PREFIX).await?;
            writer.write_all(payload).await?;
            writer.write_all(MESSAGE_SUFFIX).await?;
        } else {
            let prelude = format!("{{\"chunked\":{}}}", payload.len());
            write_header(writer, prelude.len()).await?;
            writer.write_all(prelude.as_bytes()).await?;
            for chunk in payload.chunks(CHUNK_BYTES) {
                let base64 = STANDARD.encode(chunk);
                write_header(writer, base64.len() + 2).await?;
                writer.write_all(b"\"").await?;
                writer.write_all(base64.as_bytes()).await?;
                writer.write_all(b"\"").await?;
            }
        }
        writer.flush().await
    }
}

async fn read_frame_len(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<usize>> {
    let mut header = [0; HEADER_BYTES];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    decode_header(header, DEFAULT_MAX_PAYLOAD_BYTES)
        .map(|len| Some(len as usize))
        .map_err(|error| invalid_data(format!("terminal provider frame header: {error:?}")))
}

async fn read_chunks(reader: &mut (impl AsyncRead + Unpin), total: usize) -> io::Result<Vec<u8>> {
    let mut decoded = Vec::new();
    let mut payload = Vec::new();
    while decoded.len() < total {
        let chunk_len = CHUNK_BYTES.min(total - decoded.len());
        let expected = 4 * chunk_len.div_ceil(3) + 2;
        let len = read_frame_len(reader).await?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "missing terminal provider chunk",
            )
        })?;
        if len != expected {
            return Err(invalid_data("invalid terminal provider chunk frame length"));
        }
        payload.resize(len, 0);
        reader.read_exact(&mut payload).await?;
        let encoded = payload
            .strip_prefix(b"\"")
            .and_then(|body| body.strip_suffix(b"\""))
            .ok_or_else(|| invalid_data("terminal provider chunk must be a JSON string"))?;
        let before = decoded.len();
        // Allocate once, after validating the first continuation. Base64's
        // output estimate can need two extra bytes for the final chunk.
        if decoded.capacity() == 0 {
            decoded.reserve_exact(total + 2);
        }
        STANDARD
            .decode_vec(encoded, &mut decoded)
            .map_err(invalid_data)?;
        if decoded.len() - before != chunk_len {
            return Err(invalid_data(
                "invalid terminal provider chunk decoded length",
            ));
        }
    }
    Ok(decoded)
}

async fn write_header(writer: &mut (impl AsyncWrite + Unpin), len: usize) -> io::Result<()> {
    let header = encode_header(len, DEFAULT_MAX_PAYLOAD_BYTES).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("terminal provider frame header: {error:?}"),
        )
    })?;
    writer.write_all(&header).await
}

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

struct MessageBytes {
    bytes: Vec<u8>,
    limit: usize,
}

impl io::Write for MessageBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let required = self.bytes.len() + bytes.len();
        if required > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal provider message exceeds encoded byte budget",
            ));
        }
        if required > self.bytes.capacity() {
            let target = required.max(self.bytes.capacity() * 2).min(self.limit);
            self.bytes.reserve_exact(target - self.bytes.len());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
