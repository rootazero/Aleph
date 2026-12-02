//! Thin providers for the BYO local voice endpoint (OpenAI-compatible server
//! the user runs themselves, e.g. mlx-audio). All connection values come from
//! the provider's own `GenerationProviderConfig` (populated by
//! `normalize_voice_local`): `base_url` = endpoint, `api_key` (empty = no
//! Authorization header), model/voice/format only sent when configured so the
//! server's own defaults win.

use async_trait::async_trait;

use crate::config::GenerationProviderConfig;
use crate::media::cache::CachedMedia;
use crate::media::transcription::{TranscriptionResult, TranscriptionService};

/// `TranscriptionService` backed by the BYO endpoint (`MediaProcessor` path).
pub struct LocalTranscription {
    cfg: super::inbound::SttConfig,
}

impl LocalTranscription {
    /// Build from the "local" transcription provider entry.
    #[must_use]
    pub fn from_config(config: &GenerationProviderConfig) -> Self {
        Self {
            cfg: super::inbound::SttConfig {
                api_key: config.api_key.clone().unwrap_or_default(),
                base_url: local_base_url(config),
                model: config.models.first().cloned().unwrap_or_default(),
                // No vocabulary bias here: this is the media-pipeline
                // `TranscriptionService` (attachment transcription), built from a
                // `GenerationProviderConfig` alone with no `[voice]` handle in
                // reach. The voice-conversation paths carry it.
                vocabulary: String::new(),
                timeout_seconds: config.request_timeout_secs().unwrap_or(120),
            },
        }
    }
}

#[async_trait]
impl TranscriptionService for LocalTranscription {
    async fn transcribe(
        &self,
        audio: &CachedMedia,
        language: Option<&str>,
    ) -> anyhow::Result<TranscriptionResult> {
        let bytes = super::provider::media_file::read_cached_audio(&audio.local_path).await?;
        let filename = audio
            .local_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio.bin")
            .to_string();
        // Reuse the shared whisper-dialect HTTP core (same multipart shape).
        let text = super::inbound::transcribe_bytes(
            bytes::Bytes::from(bytes),
            &filename,
            &audio.mime_type,
            language,
            &self.cfg,
        )
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
        Ok(TranscriptionResult {
            text,
            language: None,
        })
    }
}

/// Endpoint base URL from the entry, trailing slash trimmed. The configured
/// endpoint already carries its path prefix (e.g. `/v1`) — no URL rewriting.
fn local_base_url(config: &GenerationProviderConfig) -> String {
    config
        .base_url
        .as_deref()
        .unwrap_or("http://127.0.0.1:8000/v1")
        .trim_end_matches('/')
        .to_string()
}
