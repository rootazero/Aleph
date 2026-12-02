//! Bounded little-endian length-prefixed JSON over private stdio.

use crate::{WireError, MAX_FRAME_BYTES};
use serde::{de::DeserializeOwned, Serialize};
use std::io::{self, Read, Write};

impl From<io::Error> for WireError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Self::InvalidFrame,
            kind => Self::Io(kind),
        }
    }
}

/// Validate the little-endian length prefix before allocating a frame buffer.
pub fn frame_len(prefix: [u8; 4]) -> Result<usize, WireError> {
    let length = u32::from_le_bytes(prefix) as usize;
    match length {
        0 => Err(WireError::InvalidFrame),
        n if n > MAX_FRAME_BYTES => Err(WireError::FrameTooLarge),
        n => Ok(n),
    }
}

struct FrameBuffer(Vec<u8>);

impl Write for FrameBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_BYTES - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Encode a bounded JSON body. Async stdio uses the same framing as `write_frame`.
pub fn encode_frame_body<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
    let mut body = FrameBuffer(Vec::new());
    serde_json::to_writer(&mut body, value).map_err(|error| {
        if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
            WireError::FrameTooLarge
        } else {
            WireError::InvalidFrame
        }
    })?;
    Ok(body.0)
}

pub fn decode_frame_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, WireError> {
    if body.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge);
    }
    serde_json::from_slice(body).map_err(|_| WireError::InvalidFrame)
}

pub fn write_frame<W: Write, T: Serialize>(mut writer: W, value: &T) -> Result<(), WireError> {
    let body = encode_frame_body(value)?;
    writer.write_all(&(body.len() as u32).to_le_bytes())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

/// Only EOF before any header bytes is a clean stream close.
pub fn read_frame<R: Read, T: DeserializeOwned>(mut reader: R) -> Result<Option<T>, WireError> {
    let mut prefix = [0; 4];
    loop {
        match reader.read(&mut prefix[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    reader.read_exact(&mut prefix[1..])?;
    let mut body = vec![0; frame_len(prefix)?];
    reader.read_exact(&mut body)?;
    decode_frame_body(&body).map(Some)
}
