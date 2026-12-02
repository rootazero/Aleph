//! Core streaming ASR relay and private provider transport.

pub mod relay;

pub(crate) use aleph_voice_provider_ipc::StreamFinish;
pub use aleph_voice_provider_ipc::{
    StreamConfig, StreamHandles, StreamingTarget, StreamingTranscriber, TranscriptDelta,
};

pub use super::provider::build_transcriber;

pub use relay::StreamRegistry;
