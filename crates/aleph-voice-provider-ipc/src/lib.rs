//! Private stdio wire protocol between Core and the voice companion.

use std::io;

use aleph_generation_api::{GenerationError, GenerationOutput, GenerationRequest, VoiceInfo};
use aleph_protocol::panel_voice::VoiceStreamCompletion;

mod stream;
pub use stream::*;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u16 = 1;
/// Deepgram supports 250 MiB. The largest request must also fit base64
/// expansion and the JSON envelope. Most other inputs retain smaller limits.
pub const DEEPGRAM_MAX_AUDIO_BYTES: usize = 250 * 1024 * 1024;
pub const MAX_FRAME_BYTES: usize = 336 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct BackendConfig {
    pub provider_type: String,
    pub name: String,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub default_voice: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SttConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub vocabulary: String,
    pub timeout_seconds: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Generate {
        backend: BackendConfig,
        request: Box<GenerationRequest>,
    },
    Voices {
        url: String,
        api_key: String,
    },
    Transcribe {
        config: SttConfig,
        audio_b64: String,
        filename: String,
        mime: String,
        language: Option<String>,
    },
    Stream {
        target: StreamingTarget,
        config: StreamConfig,
    },
}

#[derive(Deserialize, Serialize)]
pub struct Transcript {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum OperationResult {
    Generated(GenerationOutput),
    Voices(Vec<VoiceInfo>),
    Transcript(Transcript),
    StreamFinished(VoiceStreamCompletion),
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Hello {
        version: u16,
        nonce: String,
    },
    Invoke {
        generation: u64,
        id: u64,
        operation: Operation,
    },
    Audio {
        generation: u64,
        id: u64,
        audio_b64: String,
    },
    Finish {
        generation: u64,
        id: u64,
    },
    Cancel {
        generation: u64,
        id: u64,
    },
    Shutdown,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Hello {
        version: u16,
        nonce: String,
    },
    Started {
        generation: u64,
        id: u64,
        can_finish: bool,
    },
    Event {
        generation: u64,
        id: u64,
        event: TranscriptDelta,
    },
    Result {
        generation: u64,
        id: u64,
        result: OperationResult,
    },
    Error {
        generation: u64,
        id: u64,
        error: GenerationError,
    },
    Shutdown,
}

pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    let mut prefix = [0; 4];
    if reader.read(&mut prefix[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut prefix[1..]).await?;
    let len = u32::from_le_bytes(prefix) as usize;
    if !(1..=MAX_FRAME_BYTES).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid voice frame length",
        ));
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid voice frame"))
}

pub async fn write_frame<T: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &T,
) -> io::Result<()> {
    let body = serde_json::to_vec(frame)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid voice frame"))?;
    if !(1..=MAX_FRAME_BYTES).contains(&body.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid voice frame length",
        ));
    }
    writer.write_all(&(body.len() as u32).to_le_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn framed_hello_round_trips() {
        let mut bytes = Vec::new();
        write_frame(
            &mut bytes,
            &Command::Hello {
                version: PROTOCOL_VERSION,
                nonce: "fixture".into(),
            },
        )
        .await
        .unwrap();
        let mut input = bytes.as_slice();
        let hello = read_frame::<Command>(&mut input).await.unwrap();
        assert!(
            matches!(hello, Some(Command::Hello { version: PROTOCOL_VERSION, nonce }) if nonce == "fixture")
        );
        assert!(read_frame::<Reply>(&mut input).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn truncated_or_oversized_frames_are_rejected() {
        let oversize = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes();
        for (bytes, kind) in [
            (&oversize[..], io::ErrorKind::InvalidData),
            (&[0, 0, 0, 0][..], io::ErrorKind::InvalidData),
            (&[1, 0][..], io::ErrorKind::UnexpectedEof),
            (&[2, 0, 0, 0, b'{'][..], io::ErrorKind::UnexpectedEof),
        ] {
            let result = read_frame::<Command>(&mut &*bytes).await;
            assert!(matches!(result, Err(error) if error.kind() == kind));
        }
    }
}
