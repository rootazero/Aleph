//! Voice RPC contracts shared by Core and clients.

use serde::{Deserialize, Serialize};

pub const VOICE_STATUS_METHOD: &str = "voice.status";
pub const VOICE_CAPABILITIES_CHANGED_TOPIC: &str = "capabilities.changed";

pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub const MAX_UTTERANCE_SAMPLES: usize = SAMPLE_RATE_HZ as usize * 20;
pub const MAX_PCM_BYTES: usize = MAX_UTTERANCE_SAMPLES * std::mem::size_of::<i16>();
pub const WAV_HEADER_BYTES: usize = 44;
pub const MAX_WAV_BYTES: usize = WAV_HEADER_BYTES + MAX_PCM_BYTES;
pub const MAX_WAV_BASE64_BYTES: usize = MAX_WAV_BYTES.div_ceil(3) * 4;
/// Legacy built-in Panel tab ID retained for saved layout migration.
pub const VOICE_TAB_ID: &str = "voice";
pub const VOICE_TURN_TRANSCRIBE_METHOD: &str = "voice.turn.transcribe";
pub const VOICE_TURN_SYNTHESIZE_METHOD: &str = "voice.turn.synthesize";
pub const VOICE_TURN_CANCEL_METHOD: &str = "voice.turn.cancel";

pub const VOICE_TURN_CAPTURE_METHOD: &str = "voice.turn.capture";
pub const VOICE_TURN_CAPTURE_READY_METHOD: &str = "voice.turn.capture_ready";
pub const VOICE_TURN_CAPTURE_FINISH_METHOD: &str = "voice.turn.capture_finish";
pub const VOICE_TURN_CAPTURE_CANCEL_METHOD: &str = "voice.turn.capture_cancel";

pub const VOICE_STREAM_FINISH_METHOD: &str = "voice.stream.finish";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceStreamFinishParams {
    pub stream_id: String,
}

/// Outcome of admitting a finish request. The accepted request completes asynchronously.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VoiceStreamFinishResult {
    Accepted,
    Unsupported,
    Unavailable,
}

/// Terminal proof from the adapter, delivered on `voice.transcribe.delta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VoiceStreamCompletion {
    Confirmed { text: String },
    Empty,
    Failed,
}

pub fn is_capture_control(method: &str) -> bool {
    matches!(
        method,
        VOICE_TURN_CAPTURE_READY_METHOD
            | VOICE_TURN_CAPTURE_FINISH_METHOD
            | VOICE_TURN_CAPTURE_CANCEL_METHOD
    )
}

pub fn is_native_capture_method(method: &str) -> bool {
    method == VOICE_TURN_CAPTURE_METHOD || is_capture_control(method)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceErrorKind {
    InvalidAudio,
    NoSpeech,
    TooLarge,
    NotConfigured,
    OfflineUnavailable,
    UnsupportedLanguage,
    PermissionDenied,
    ProviderFailed,
    UnsupportedOutput,
    CaptureUnavailable,
    Cancelled,
}
