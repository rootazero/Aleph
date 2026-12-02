use aleph_protocol::panel_voice::VoiceStreamCompletion;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Backend-agnostic transcript update. `committed` is locked (won't change);
/// `interim` is the floating hypothesis (may be rewritten next delta).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TranscriptDelta {
    #[serde(default)]
    pub committed: String,
    #[serde(default)]
    pub interim: String,
    /// Backend explicitly signaled end-of-utterance (best-effort; Panel VAD is
    /// authoritative for turn segmentation, this is advisory only).
    #[serde(default)]
    pub utterance_end: bool,
    /// Backend reported a fatal condition (busy queue, server error, forced
    /// disconnect). The adapter's bridge task shuts down after emitting this,
    /// so the relay's terminal `closed` event follows; clients should treat the
    /// stream as dead and fall back to the batch path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Per-session open parameters handed to an adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamConfig {
    pub sample_rate: u32,
    pub language: Option<String>,
}

impl StreamConfig {
    #[must_use]
    pub fn new(language: Option<String>) -> Self {
        Self {
            sample_rate: 16_000,
            language,
        }
    }
}

/// Channels bridging the relay and a backend session: relay pushes s16le audio
/// frames into `audio_tx`; backend deltas arrive on `delta_rx`.
#[must_use]
pub struct StreamHandles {
    /// s16le PCM frames, 16 kHz mono (matches `StreamConfig::sample_rate`).
    pub audio_tx: mpsc::Sender<Vec<u8>>,
    pub delta_rx: mpsc::Receiver<TranscriptDelta>,
    pub finish: Option<StreamFinish>,
    pub cancellation: CancellationToken,
}

pub struct StreamFinish {
    pub request: oneshot::Sender<()>,
    pub result: oneshot::Receiver<VoiceStreamCompletion>,
}

/// The Aleph contract. Each vendor protocol implements this; `build_transcriber`
/// picks the impl from config (provider-neutral — local self-host and cloud are
/// just different `base_url`/`provider` values).
#[async_trait]
pub trait StreamingTranscriber: Send + Sync {
    async fn open(&self, cfg: StreamConfig) -> anyhow::Result<StreamHandles>;
}

/// Resolved streaming target (from `[voice.streaming]` config, provider-neutral).
#[derive(Clone, Serialize, Deserialize)]
pub struct StreamingTarget {
    /// `"deepgram"` | `"whisperlive"` (case-insensitive; unknown → Deepgram).
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub language: Option<String>,
    /// ASR model requested from the backend. Empty = adapter default
    /// (WhisperLive: `"small"`; Deepgram dialect: server default).
    pub model: String,
    /// Rendered `[voice] vocabulary` hint. Consumed by the WhisperLive handshake
    /// (`hotwords` + `initial_prompt`); the Deepgram dialect deliberately ignores
    /// it (see the config field's docs — the parameter name there is
    /// model-dependent and a wrong guess is a 400).
    pub vocabulary: String,
}

impl std::fmt::Debug for StreamingTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingTarget")
            .field("provider", &self.provider)
            .field("base_url", &"<redacted>")
            .field("api_key", &"<redacted>")
            .field("language", &self.language)
            .field("model", &self.model)
            .field("vocabulary", &self.vocabulary)
            .finish()
    }
}
