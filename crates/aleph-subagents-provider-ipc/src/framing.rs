use std::io::{self, Write};

use aleph_protocol::framing::{
    decode_header, encode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES,
};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const FRAME_BYTES: usize = DEFAULT_MAX_PAYLOAD_BYTES as usize;
const INLINE_BYTES: usize = FRAME_BYTES - 1;
const INLINE: u8 = 0;
const CHUNKED: u8 = 1;
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// Read one logical message. Only discard a pending read when discarding its pipe.
pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    let Some(size) = read_length(reader).await? else {
        return Ok(None);
    };
    let encoding = reader.read_u8().await?;
    let payload = match encoding {
        INLINE if size > 1 => {
            let mut bytes = vec![0; size - 1];
            reader.read_exact(&mut bytes).await?;
            bytes
        }
        CHUNKED if size == 1 + size_of::<u32>() => {
            let total = reader.read_u32().await? as usize;
            if !(INLINE_BYTES + 1..=MAX_MESSAGE_BYTES).contains(&total) {
                return Err(invalid("invalid Subagents message size"));
            }
            let mut bytes = Vec::with_capacity(total);
            while bytes.len() < total {
                let expected = (total - bytes.len()).min(FRAME_BYTES);
                if read_length(reader).await? != Some(expected) {
                    return Err(invalid("invalid Subagents message chunk size"));
                }
                let offset = bytes.len();
                bytes.resize(offset + expected, 0);
                reader.read_exact(&mut bytes[offset..]).await?;
            }
            bytes
        }
        _ => return Err(invalid("invalid Subagents frame encoding")),
    };
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(|_| invalid("invalid Subagents JSON"))
}

pub async fn write_frame<T: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> io::Result<()> {
    let mut bytes = MessageBuffer(Vec::new());
    serde_json::to_writer(&mut bytes, value)
        .map_err(|_| invalid("cannot encode Subagents message within its size limit"))?;
    if bytes.0.len() <= INLINE_BYTES {
        write_length(writer, 1 + bytes.0.len()).await?;
        writer.write_u8(INLINE).await?;
        writer.write_all(&bytes.0).await?;
    } else {
        write_length(writer, 1 + size_of::<u32>()).await?;
        writer.write_u8(CHUNKED).await?;
        writer.write_u32(bytes.0.len() as u32).await?;
        for chunk in bytes.0.chunks(FRAME_BYTES) {
            write_length(writer, chunk.len()).await?;
            writer.write_all(chunk).await?;
        }
    }
    writer.flush().await
}

async fn read_length(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<usize>> {
    let mut header = [0; HEADER_BYTES];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    decode_header(header, DEFAULT_MAX_PAYLOAD_BYTES)
        .map(|len| Some(len as usize))
        .map_err(|_| invalid("invalid Subagents frame size"))
}

async fn write_length(writer: &mut (impl AsyncWrite + Unpin), length: usize) -> io::Result<()> {
    let header = encode_header(length, DEFAULT_MAX_PAYLOAD_BYTES)
        .map_err(|_| invalid("invalid Subagents frame size"))?;
    writer.write_all(&header).await
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct MessageBuffer(Vec<u8>);

impl Write for MessageBuffer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.len() > MAX_MESSAGE_BYTES - self.0.len() {
            return Err(invalid("Subagents message exceeds its size limit"));
        }
        self.0.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
