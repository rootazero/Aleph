use std::{future::Future, path::Path, pin::Pin, time::Duration};

use aleph_voice_provider_ipc::{
    BackendConfig, Operation, OperationResult, SttConfig, DEEPGRAM_MAX_AUDIO_BYTES,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};

use super::{media_file, VoiceProviderError};
use crate::config::GenerationProviderConfig;
use crate::generation::{
    static_voices_for_provider_type, GenerationError, GenerationOutput, GenerationProvider,
    GenerationRequest, GenerationResult, GenerationType, VoiceInfo,
};

pub(super) const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
static LARGE_TRANSCRIPTION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(crate) fn dedicated_type(provider_type: &str) -> Option<GenerationType> {
    match provider_type {
        "openai_whisper" | "deepgram_stt" => Some(GenerationType::Transcription),
        "azure_speech" | "cartesia" | "deepgram_tts" | "elevenlabs" | "minimax_tts"
        | "volcengine_tts" | "openai_tts" => Some(GenerationType::Speech),
        _ => None,
    }
}

pub(crate) struct VoiceGeneration {
    backend: BackendConfig,
    capabilities: Vec<GenerationType>,
}

impl VoiceGeneration {
    pub(crate) fn new(
        name: &str,
        config: &GenerationProviderConfig,
        provider_type: &str,
        capabilities: Vec<GenerationType>,
        default_model: Option<String>,
    ) -> GenerationResult<Self> {
        if provider_type != "local"
            && config
                .api_key
                .as_ref()
                .is_none_or(|key| key.trim().is_empty())
        {
            return Err(GenerationError::authentication(
                format!("API key is required for provider '{name}'"),
                name,
            ));
        }
        if provider_type == "azure_speech"
            && config
                .base_url
                .as_deref()
                .is_none_or(|url| url.trim().is_empty())
        {
            return Err(GenerationError::invalid_parameters(
                "Azure Speech requires base_url (full URL or region name like 'eastus')",
                Some("base_url".to_string()),
            ));
        }
        Ok(Self {
            backend: BackendConfig {
                provider_type: provider_type.to_owned(),
                name: name.to_owned(),
                api_key: config.api_key.clone(),
                base_url: config.base_url.clone(),
                default_model,
                default_voice: config.defaults.voice.clone(),
                timeout_seconds: config.request_timeout_secs(),
            },
            capabilities,
        })
    }
}

impl GenerationProvider for VoiceGeneration {
    fn generate(
        &self,
        mut request: GenerationRequest,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>> {
        Box::pin(async move {
            if !self.supports(request.generation_type) {
                return Err(GenerationError::unsupported_generation_type(
                    request.generation_type.to_string(),
                    &self.backend.name,
                ));
            }
            let provider = provider()?;
            let work = provider.admit().map_err(generation_error)?;
            let mut large_audio_slot = None;
            if request.generation_type == GenerationType::Transcription {
                let source = transcription_source(&request);
                let can_hold_large_audio = self.backend.provider_type == "deepgram_stt"
                    && (!source.starts_with("data:")
                        || source.len() > MAX_AUDIO_BYTES.div_ceil(3) * 4);
                tokio::select! {
                    biased;
                    _ = work.cancellation().cancelled() => return Err(GenerationError::Cancelled),
                    result = async {
                        let limit = if can_hold_large_audio {
                            large_audio_slot = Some(LARGE_TRANSCRIPTION.acquire().await.map_err(|_| GenerationError::Cancelled)?);
                            DEEPGRAM_MAX_AUDIO_BYTES
                        } else {
                            MAX_AUDIO_BYTES
                        };
                        prepare_transcription(&mut request, limit).await
                    } => result?,
                }
            }
            let mut backend = self.backend.clone();
            if backend.provider_type == "openai_compat" {
                backend.provider_type = match request.generation_type {
                    GenerationType::Speech => "openai_tts",
                    _ => "openai_whisper",
                }
                .to_owned();
            }
            let operation = Operation::Generate {
                backend,
                request: Box::new(request),
            };
            match provider
                .execute(&work, operation)
                .await
                .map_err(generation_error)?
            {
                OperationResult::Generated(output) => Ok(output),
                _ => Err(generation_error(VoiceProviderError::Protocol)),
            }
        })
    }

    fn name(&self) -> &str {
        &self.backend.name
    }

    fn supported_types(&self) -> Vec<GenerationType> {
        self.capabilities.clone()
    }

    fn default_model(&self) -> Option<&str> {
        self.backend.default_model.as_deref()
    }

    fn list_voices(&self) -> Vec<VoiceInfo> {
        static_voices_for_provider_type(&self.backend.provider_type)
    }
}

fn transcription_source(request: &GenerationRequest) -> &str {
    request
        .params
        .reference_audio
        .as_deref()
        .unwrap_or(&request.prompt)
}

async fn prepare_transcription(
    request: &mut GenerationRequest,
    limit: usize,
) -> GenerationResult<()> {
    let source = transcription_source(request);
    let audio = if source.starts_with("data:") {
        if source.len() > limit.div_ceil(3) * 4 + 256 {
            return Err(too_large(limit));
        }
        source.to_owned()
    } else {
        let (bytes, mime) = if source.starts_with("http://") || source.starts_with("https://") {
            use crate::security::ssrf::{safe_fetch, SafeFetchRequest, SsrfPolicy};
            let response = safe_fetch(
                source,
                &SsrfPolicy::default(),
                SafeFetchRequest::get(Duration::from_secs(30)).with_max_body_bytes(limit),
            )
            .await
            .map_err(|e| GenerationError::network(format!("Audio fetch failed: {e}")))?;
            (
                response.body,
                media_file::mime_from_extension(
                    Path::new(source).extension().and_then(|ext| ext.to_str()),
                ),
            )
        } else {
            let (bytes, _, mime) = media_file::load_local(Path::new(source), limit).await?;
            (bytes, mime)
        };
        if bytes.len() > limit {
            return Err(too_large(limit));
        }
        format!("data:{mime};base64,{}", STANDARD.encode(&bytes))
    };
    request.prompt.clear();
    request.params.reference_audio = Some(audio);
    Ok(())
}

fn too_large(limit: usize) -> GenerationError {
    GenerationError::invalid_parameters(
        format!("Voice input exceeds {} MiB", limit / (1024 * 1024)),
        Some("audio_size".into()),
    )
}

fn encode_audio(bytes: &[u8]) -> GenerationResult<String> {
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(too_large(MAX_AUDIO_BYTES));
    }
    Ok(STANDARD.encode(bytes))
}

fn provider() -> GenerationResult<std::sync::Arc<super::VoiceProviderSupervisor>> {
    crate::config::live_apply::voice_provider()
        .ok_or_else(|| generation_error(VoiceProviderError::Unavailable))
}

fn generation_error(error: VoiceProviderError) -> GenerationError {
    match error {
        VoiceProviderError::Backend(error) => error,
        VoiceProviderError::Cancelled => GenerationError::Cancelled,
        VoiceProviderError::Timeout(duration) => GenerationError::timeout(duration),
        other => GenerationError::provider(other.to_string(), None, "voice"),
    }
}

// HTTP policy fixtures run without a staged companion executable.
#[cfg(test)]
#[path = "../../../../crates/aleph-voice-provider/src/backend/stt.rs"]
mod test_transport;

pub(crate) async fn transcribe_raw(
    config: &SttConfig,
    bytes: &[u8],
    filename: &str,
    mime: &str,
    language: Option<&str>,
) -> GenerationResult<aleph_voice_provider_ipc::Transcript> {
    #[cfg(test)]
    if crate::config::live_apply::voice_provider().is_none() {
        if bytes.len() > MAX_AUDIO_BYTES {
            return Err(too_large(MAX_AUDIO_BYTES));
        }
        return test_transport::transcribe_bytes(
            bytes::Bytes::copy_from_slice(bytes),
            filename,
            mime,
            language,
            config,
        )
        .await
        .map_err(|error| GenerationError::provider(error, None, "voice"));
    }
    let provider = provider()?;
    let work = provider.admit().map_err(generation_error)?;
    let operation = Operation::Transcribe {
        config: config.clone(),
        audio_b64: encode_audio(bytes)?,
        filename: filename.to_owned(),
        mime: mime.to_owned(),
        language: language.map(str::to_owned),
    };
    match provider
        .execute(&work, operation)
        .await
        .map_err(generation_error)?
    {
        OperationResult::Transcript(text) => Ok(text),
        _ => Err(generation_error(VoiceProviderError::Protocol)),
    }
}

pub(crate) async fn list_voices(url: String, api_key: String) -> GenerationResult<Vec<VoiceInfo>> {
    let provider = provider()?;
    let work = provider.admit().map_err(generation_error)?;
    match provider
        .execute(&work, Operation::Voices { url, api_key })
        .await
        .map_err(generation_error)?
    {
        OperationResult::Voices(voices) => Ok(voices),
        _ => Err(generation_error(VoiceProviderError::Protocol)),
    }
}
