use std::io;

use aleph_protocol::framing::{decode_header, encode_header, HEADER_BYTES};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES as MAX_PAYLOAD_BYTES;

pub async fn read_frame<R, T>(reader: &mut R) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut header = [0; HEADER_BYTES];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let len = decode_header(header, MAX_PAYLOAD_BYTES).map_err(frame_error)?;
    let mut payload = vec![0; len as usize];
    reader.read_exact(&mut payload).await?;
    let text = std::str::from_utf8(&payload).map_err(invalid_data)?;
    serde_json::from_str(text).map(Some).map_err(invalid_data)
}

pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut payload = Payload::default();
    serde_json::to_writer(&mut payload, value).map_err(invalid_data)?;
    let payload = payload.0;
    let header = encode_header(payload.len(), MAX_PAYLOAD_BYTES).map_err(frame_error)?;
    writer.write_all(&header).await?;
    writer.write_all(&payload).await?;
    writer.flush().await
}

/// Construct one bounded packet for a nonblocking, single-write submission.
pub fn packet<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let mut payload = Payload(vec![0; HEADER_BYTES]);
    serde_json::to_writer(&mut payload, value).map_err(invalid_data)?;
    let mut bytes = payload.0;
    let header =
        encode_header(bytes.len() - HEADER_BYTES, MAX_PAYLOAD_BYTES).map_err(frame_error)?;
    bytes[..HEADER_BYTES].copy_from_slice(&header);
    Ok(bytes)
}

#[derive(Default)]
struct Payload(Vec<u8>);

impl io::Write for Payload {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PAYLOAD_BYTES as usize - self.0.len() {
            return Err(invalid_data("sandbox provider frame exceeds payload limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn frame_error(error: aleph_protocol::framing::FrameError) -> io::Error {
    invalid_data(format!("invalid sandbox provider frame: {error:?}"))
}

fn invalid_data(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
