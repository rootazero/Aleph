use aleph_generation_api::{
    GenerationError, GenerationOutput, GenerationProvider, GenerationRequest, GenerationResult,
};
use aleph_voice_provider_ipc::BackendConfig;

use aleph_generation_api::{
    http::{self, WithRequestTimeout},
    url_normalize,
};
mod azure_speech;
use azure_speech::AzureSpeechProvider;
mod cartesia;
use cartesia::CartesiaProvider;
mod deepgram_stt;
use deepgram_stt::DeepgramSttProvider;
mod deepgram_tts;
use deepgram_tts::DeepgramTtsProvider;
mod elevenlabs;
use elevenlabs::ElevenLabsProvider;
mod minimax_tts;
use minimax_tts::MinimaxTtsProvider;
mod volcengine_tts;
use volcengine_tts::VolcengineTtsProvider;
mod openai_tts;
use openai_tts::OpenAiTtsProvider;
mod openai_whisper;
use openai_whisper::OpenAiWhisperProvider;

pub async fn generate(
    config: BackendConfig,
    request: GenerationRequest,
) -> GenerationResult<GenerationOutput> {
    let api_key = config.api_key.clone().unwrap_or_default();
    let default_model = config.default_model.clone();
    let resolved_url = config
        .base_url
        .as_deref()
        .map(url_normalize::resolve_base_url);
    let provider: Box<dyn GenerationProvider> = match config.provider_type.as_str() {
        "azure_speech" => Box::new(
            AzureSpeechProvider::new(
                api_key,
                config.base_url.clone(),
                config
                    .default_voice
                    .clone()
                    .or_else(|| default_model.clone()),
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "cartesia" => Box::new(
            CartesiaProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                config.default_voice.clone(),
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "deepgram_stt" => Box::new(
            DeepgramSttProvider::new(api_key, config.base_url.clone(), default_model.clone())?
                .with_timeout(config.timeout_seconds)?,
        ),
        "deepgram_tts" => Box::new(
            DeepgramTtsProvider::new(api_key, config.base_url.clone(), default_model.clone())?
                .with_timeout(config.timeout_seconds)?,
        ),
        "elevenlabs" => Box::new(
            ElevenLabsProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                config.default_voice.clone(),
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "minimax_tts" => Box::new(
            MinimaxTtsProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                config.default_voice.clone(),
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "volcengine_tts" => Box::new(
            VolcengineTtsProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                config.default_voice.clone(),
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "openai_tts" => Box::new(
            OpenAiTtsProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                config.default_voice.clone(),
                resolved_url,
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "openai_whisper" => Box::new(
            OpenAiWhisperProvider::new(
                api_key,
                config.base_url.clone(),
                default_model.clone(),
                resolved_url,
            )?
            .with_timeout(config.timeout_seconds)?,
        ),
        "replicate" => {
            let mut builder = aleph_generation_api::replicate::ReplicateProvider::builder(api_key)
                .supported_types(vec![request.generation_type])
                .timeout_secs(config.timeout_seconds);
            if let Some(endpoint) = config.base_url {
                builder = builder.endpoint(endpoint);
            }
            if let Some(model) = default_model {
                builder = builder.add_model("default", model.as_str());
            }
            Box::new(builder.try_build()?)
        }
        "fal" => {
            let mut builder =
                aleph_generation_api::fal::FalProvider::builder(&config.name, api_key)
                    .supported_types(vec![request.generation_type])
                    .timeout_secs(config.timeout_seconds);
            if let Some(endpoint) = config.base_url {
                builder = builder.endpoint(endpoint);
            }
            if let Some(model) = default_model {
                builder = builder.model(model);
            }
            Box::new(builder.build()?)
        }
        "local" => return local::generate(&config, request).await,
        _ => {
            return Err(GenerationError::unsupported_generation_type(
                request.generation_type.to_string(),
                &config.name,
            ))
        }
    };
    provider.generate(request).await
}

pub(crate) use voices::fetch as voices;

pub async fn transcribe(
    config: &aleph_voice_provider_ipc::SttConfig,
    audio_b64: &str,
    filename: &str,
    mime: &str,
    language: Option<&str>,
) -> GenerationResult<aleph_voice_provider_ipc::Transcript> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio_b64)
        .map_err(|_| GenerationError::invalid_parameters("Invalid audio data", None))?;
    stt::transcribe_bytes(bytes::Bytes::from(bytes), filename, mime, language, config)
        .await
        .map_err(|error| GenerationError::provider(error, None, "whisper"))
}

mod local;
mod stt;
mod voices;
