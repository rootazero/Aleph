//! Standalone outbound MCP provider over a private, versioned stdio pipe.

mod binding;
mod connection;
mod error;
mod error_class;
mod modern;
mod runtime;
mod sampling;
mod tool_sanitize;
mod transport;

use aleph_mcp_provider_ipc::{WireError, decode_frame_body, encode_frame_body, frame_len};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use aleph_mcp_provider_ipc::{jsonrpc, prompts, protocol, resources, types};
use error_class::{McpErrorKind, classify_mcp_error};
pub use runtime::serve;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[doc(hidden)]
pub fn run_stdio_supervisor() -> Option<bool> {
    transport::process::supervisor_main(std::env::args_os())
}

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn start_guardian_observation() -> std::io::Result<()> {
    transport::process::start_guardian_observation()
}

async fn read_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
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

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &impl Serialize,
) -> Result<(), WireError> {
    let body = encode_frame_body(value)?;
    writer.write_all(&(body.len() as u32).to_le_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
