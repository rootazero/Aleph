//! Async pipe I/O using the shared provider frame codec and byte limit.

use aleph_mcp_provider_ipc::{decode_frame_body, encode_frame_body, frame_len, WireError};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(super) async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<Option<T>, WireError> {
    let mut prefix = [0; 4];
    if reader.read(&mut prefix[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut prefix[1..]).await?;
    let mut body = vec![0; frame_len(prefix)?];
    reader.read_exact(&mut body).await?;
    decode_frame_body(&body).map(Some)
}

pub(super) async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &impl Serialize,
) -> Result<(), WireError> {
    let body = encode_frame_body(frame)?;
    write_encoded_frame(writer, &body).await
}

pub(super) async fn write_encoded_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    body: &[u8],
) -> Result<(), WireError> {
    writer.write_all(&(body.len() as u32).to_le_bytes()).await?;
    writer.write_all(body).await?;
    writer.flush().await?;
    Ok(())
}
