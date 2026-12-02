//! Whisper-dialect STT transport: the HTTP core every transcription path
//! shares, plus the [`SttSource`] local→cloud degradation wrapper.
//!
//! No provider selection here (see [`super::provider`]) and no channel
//! semantics (see [`super`]) — this file only knows how to turn audio bytes
//! into text against one resolved endpoint.

use tracing::warn;

pub use aleph_voice_provider_ipc::SttConfig;

/// STT source. Local is the BYO endpoint (P7: a request failure against it
/// retries once on the pre-resolved cloud fallback); Static is pure cloud.
#[derive(Clone)]
pub enum SttSource {
    Static(SttConfig),
    /// BYO local endpoint, with an optional pre-resolved cloud fallback (spec
    /// §4.6: a local request failure falls back to cloud automatically; a
    /// cloud default never falls back to local).
    Local {
        config: SttConfig,
        fallback: Option<Box<SttConfig>>,
    },
}

/// Transcribe through an [`SttSource`]: P7 degradation lives here — when the
/// local endpoint request fails and a cloud fallback was resolved, retry once
/// against the cloud before surfacing the error. `Bytes` clones are O(1)
/// refcount bumps, so holding the retry copy costs nothing.
pub async fn transcribe_with_source(
    bytes: bytes::Bytes,
    filename: &str,
    mime: &str,
    language: Option<&str>,
    source: &SttSource,
) -> Result<String, String> {
    match source {
        SttSource::Static(cfg) => transcribe_bytes(bytes, filename, mime, language, cfg).await,
        SttSource::Local { config, fallback } => match fallback {
            Some(cloud) => {
                match transcribe_bytes(bytes.clone(), filename, mime, language, config).await {
                    Ok(text) => Ok(text),
                    Err(e) => {
                        warn!(
                            error = %e,
                            "local STT request failed — retrying once on cloud fallback"
                        );
                        transcribe_bytes(bytes, filename, mime, language, cloud).await
                    }
                }
            }
            None => transcribe_bytes(bytes, filename, mime, language, config).await,
        },
    }
}

/// Send raw audio bytes to a Whisper-compatible API and return the transcript.
///
/// Backend-agnostic core shared by the channel inbound middleware
/// ([`super::process_inbound_voice`]) and the `voice.transcribe` panel RPC.
/// `language` is an optional ISO 639-1 hint passed natively to the API.
pub async fn transcribe_bytes(
    bytes: bytes::Bytes,
    filename: &str,
    mime: &str,
    language: Option<&str>,
    config: &SttConfig,
) -> Result<String, String> {
    super::super::provider::batch::transcribe_raw(config, &bytes, filename, mime, language)
        .await
        .map(|result| crate::gateway::voice::hallucination::filter_transcript(&result.text))
        .map_err(|error| error.to_string())
}
