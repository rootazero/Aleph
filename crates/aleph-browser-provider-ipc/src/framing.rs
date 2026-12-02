use std::io;

use aleph_protocol::framing::{
    decode_header, encode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES,
};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const CONTROL_FRAME_LIMIT: u32 = DEFAULT_MAX_PAYLOAD_BYTES;
/// Base64 expands a full accepted viewer JPEG to at most 11 MiB.
pub const BULK_FRAME_LIMIT: u32 = 12 * 1024 * 1024;

/// The reader owns one lane. If a read is canceled, discard that lane because
/// it may have consumed only part of its current frame.
pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
    limit: u32,
) -> io::Result<Option<T>> {
    let mut header = [0; HEADER_BYTES];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let len = decode_header(header, limit).map_err(frame_error)?;
    let mut payload = vec![0; len as usize];
    reader.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload).map(Some).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid browser provider JSON at {}:{}",
                err.line(),
                err.column()
            ),
        )
    })
}

pub async fn write_frame<T: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    value: &T,
    limit: u32,
) -> io::Result<()> {
    let mut payload = BoundedJson {
        bytes: Vec::new(),
        limit: limit as usize,
    };
    serde_json::to_writer(&mut payload, value)?;
    let header = encode_header(payload.bytes.len(), limit).map_err(frame_error)?;
    writer.write_all(&header).await?;
    writer.write_all(&payload.bytes).await?;
    writer.flush().await
}

fn frame_error(error: aleph_protocol::framing::FrameError) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("invalid browser provider frame: {error:?}"),
    )
}

struct BoundedJson {
    bytes: Vec<u8>,
    limit: usize,
}

impl io::Write for BoundedJson {
    fn write(&mut self, value: &[u8]) -> io::Result<usize> {
        if value.len() > self.limit - self.bytes.len() {
            return Err(frame_error(aleph_protocol::framing::FrameError::Oversize));
        }
        self.bytes.extend_from_slice(value);
        Ok(value.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
