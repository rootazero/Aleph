use std::io;

use aleph_protocol::framing::{
    decode_header, encode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::value::RawValue;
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
enum WireFrame<'a> {
    #[serde(borrow)]
    Message(&'a RawValue),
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
    match serde_json::from_slice(&payload).map_err(invalid_data)? {
        WireFrame::Message(message) => serde_json::from_str(message.get())
            .map(Some)
            .map_err(invalid_data),
        WireFrame::Chunked(total) => {
            if !(SINGLE_MESSAGE_LIMIT + 1..=MAX_MESSAGE_BYTES).contains(&total) {
                return Err(invalid_data(
                    "invalid terminal provider chunk aggregate length",
                ));
            }
            drop(payload);
            let payload = read_chunks(reader, total).await?;
            serde_json::from_slice(&payload)
                .map(Some)
                .map_err(invalid_data)
        }
    }
}

/// Write and flush one logical frame. A chunked message occupies consecutive
/// physical frames on the sole writer. If a write fails or is cancelled, drop
/// the stream because the peer may have received only a prefix of the message.
pub async fn write_frame<T: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &T,
) -> io::Result<()> {
    let mut payload = MessageBytes(Vec::new());
    serde_json::to_writer(&mut payload, frame)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let payload = payload.0;
    if payload.len() <= SINGLE_MESSAGE_LIMIT {
        let len = MESSAGE_PREFIX.len() + payload.len() + MESSAGE_SUFFIX.len();
        write_header(writer, len).await?;
        writer.write_all(MESSAGE_PREFIX).await?;
        writer.write_all(&payload).await?;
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
        let encoded: &str = serde_json::from_slice(&payload).map_err(invalid_data)?;
        if encoded.len() != expected - 2 {
            return Err(invalid_data(
                "invalid terminal provider chunk encoding length",
            ));
        }
        let before = decoded.len();
        // Reserve exact bytes to keep reassembly within the declared aggregate
        // (base64's output estimate can require two additional scratch bytes).
        decoded.reserve_exact(chunk_len + 2);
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

struct MessageBytes(Vec<u8>);

impl io::Write for MessageBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_MESSAGE_BYTES - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal provider message exceeds aggregate limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
