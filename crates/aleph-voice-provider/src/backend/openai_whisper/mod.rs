//! `OpenAI` Whisper transcription provider (`GenerationType::Transcription`).
//!
//! Mirrors [`OpenAiTtsProvider`](super::openai_tts) on the reverse direction:
//! takes an audio source (local file path in `request.prompt`, or URL /
//! base64 in `request.params.reference_audio`) and returns transcribed text
//! as UTF-8 bytes with `content_type: text/plain; charset=utf-8`.
//!
//! This sits next to [`crate::media::whisper::WhisperTranscription`] but
//! serves a different layer — the media pipeline auto-transcribes incoming
//! audio attachments to enrich agent input, whereas this provider responds
//! to explicit `audio_transcribe`-style tool calls or RPC generation
//! requests. Both share the underlying Whisper REST API.
//!
//! # Endpoint
//!
//! - `POST {base_url}/v1/audio/transcriptions` (multipart/form-data)
//! - `Authorization: Bearer {api_key}`
//! - Required form parts: `file`, `model`
//! - Optional: `language`, `prompt` (transcription hint), `response_format`
//!
//! # Limits
//!
//! Whisper enforces a 25 MB upload cap; we reject larger files locally to
//! avoid wasting an upload round-trip.

use super::url_normalize::ResolvedUrl;
use crate::generation::{
    GenerationData, GenerationError, GenerationMetadata, GenerationOutput, GenerationProvider,
    GenerationRequest, GenerationResult, GenerationType,
};
use base64::Engine as _;
use reqwest::{multipart, Client};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[cfg(test)]
mod tests;
pub mod types;

pub use types::{OpenAiError, OpenAiErrorResponse, WhisperResponse};

/// Default API endpoint for `OpenAI`.
const DEFAULT_ENDPOINT: &str = "https://api.openai.com";

/// Default Whisper model.
const DEFAULT_MODEL: &str = "whisper-1";

/// Default request timeout — audio uploads can be slow.
const DEFAULT_TIMEOUT_SECS: u64 = 120;

/// `OpenAI`'s 25 MB upload cap. We reject locally rather than waste the request.
const MAX_AUDIO_BYTES: u64 = 25 * 1024 * 1024;

/// `OpenAI` Whisper transcription provider.
#[derive(Clone)]
pub struct OpenAiWhisperProvider {
    client: Client,
    api_key: String,
    /// Fully resolved transcription endpoint (e.g. `https://api.openai.com/v1/audio/transcriptions`).
    endpoint: String,
    model: String,
}

impl std::fmt::Debug for OpenAiWhisperProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiWhisperProvider")
            .field("api_key", &"[REDACTED]")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .finish()
    }
}

impl crate::generation::providers::http::WithRequestTimeout for OpenAiWhisperProvider {
    fn request_client_mut(&mut self) -> &mut reqwest::Client {
        &mut self.client
    }
}

impl OpenAiWhisperProvider {
    /// Construct a new Whisper provider.
    pub fn new<S: Into<String>>(
        api_key: S,
        base_url: Option<String>,
        model: Option<String>,
        resolved_url: Option<ResolvedUrl>,
    ) -> GenerationResult<Self> {
        let api_key = api_key.into();
        if api_key.trim().is_empty() {
            return Err(GenerationError::authentication(
                "API key cannot be empty",
                "openai-whisper",
            ));
        }

        let client = Client::builder()
            .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
            .build()
            .map_err(|e| GenerationError::network(format!("Failed to build HTTP client: {e}")))?;

        let resolved = resolved_url.unwrap_or_else(|| {
            let url = base_url.unwrap_or_else(|| DEFAULT_ENDPOINT.to_string());
            super::url_normalize::resolve_base_url(&url)
        });
        let endpoint = resolved.primary_endpoint(GenerationType::Transcription);

        Ok(Self {
            client,
            api_key,
            endpoint,
            model: model.unwrap_or_else(|| DEFAULT_MODEL.to_string()),
        })
    }

    fn load_audio(request: &GenerationRequest) -> GenerationResult<(Vec<u8>, String, String)> {
        let audio = request
            .params
            .reference_audio
            .as_deref()
            .and_then(|source| source.strip_prefix("data:"))
            .ok_or_else(|| {
                GenerationError::invalid_parameters(
                    "Voice provider requires admitted audio bytes",
                    Some("reference_audio".to_string()),
                )
            })?;
        decode_data_url(audio)
    }

    fn parse_error(&self, status: reqwest::StatusCode, body: &str) -> GenerationError {
        if let Ok(env) = serde_json::from_str::<types::OpenAiErrorResponse>(body) {
            let msg = env.error.message;
            if msg.contains("rate limit") || msg.contains("Rate limit") {
                return GenerationError::rate_limit(&msg, None);
            }
        }
        match status.as_u16() {
            401 => GenerationError::authentication("Invalid API key", "openai-whisper"),
            429 => GenerationError::rate_limit("Rate limit exceeded", None),
            400 => GenerationError::invalid_parameters(body.to_string(), None),
            500..=599 => GenerationError::provider(
                format!("OpenAI server error: {body}"),
                Some(status.as_u16()),
                "openai-whisper",
            ),
            _ => GenerationError::provider(
                format!("Whisper API error: {body}"),
                Some(status.as_u16()),
                "openai-whisper",
            ),
        }
    }
}

impl GenerationProvider for OpenAiWhisperProvider {
    fn generate(
        &self,
        request: GenerationRequest,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>> {
        Box::pin(async move {
            if request.generation_type != GenerationType::Transcription {
                return Err(GenerationError::unsupported_generation_type(
                    request.generation_type.to_string(),
                    "openai-whisper",
                ));
            }

            let started_at = Instant::now();
            let (audio_bytes, file_name, mime_hint) = Self::load_audio(&request)?;

            let size = audio_bytes.len() as u64;
            if size > MAX_AUDIO_BYTES {
                return Err(GenerationError::invalid_parameters(
                    format!(
                        "Audio file too large: {size} bytes (Whisper limit: {MAX_AUDIO_BYTES} bytes)"
                    ),
                    Some("audio_size".to_string()),
                ));
            }

            let model = request
                .params
                .model
                .clone()
                .unwrap_or_else(|| self.model.clone());

            let file_part = multipart::Part::bytes(audio_bytes)
                .file_name(file_name)
                .mime_str(&mime_hint)
                .map_err(|e| {
                    GenerationError::invalid_parameters(
                        format!("Invalid mime type for audio: {e}"),
                        Some("mime_type".to_string()),
                    )
                })?;

            let mut form = multipart::Form::new()
                .part("file", file_part)
                .text("model", model.clone())
                .text("response_format", "verbose_json");

            if let Some(ref lang) = request.params.language {
                form = form.text("language", lang.clone());
            }
            // Allow callers to pass a transcription hint via the prompt when
            // reference_audio carries the actual source.
            if request.params.reference_audio.is_some() && !request.prompt.trim().is_empty() {
                form = form.text("prompt", request.prompt.clone());
            }

            debug!(url = %self.endpoint, model = %model, "sending Whisper request");

            let response = self
                .client
                .post(&self.endpoint)
                .bearer_auth(&self.api_key)
                .multipart(form)
                .send()
                .await
                .map_err(|e| {
                    if e.is_timeout() {
                        GenerationError::timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
                    } else if e.is_connect() {
                        GenerationError::network(format!("Connection failed: {e}"))
                    } else {
                        GenerationError::network(e.to_string())
                    }
                })?;

            let status = response.status();
            if !status.is_success() {
                let body = response.text().await.map_err(|e| {
                    GenerationError::network(format!("Failed to read error body: {e}"))
                })?;
                error!(status = %status, body = %body, "Whisper API request failed");
                return Err(self.parse_error(status, &body));
            }

            let whisper: types::WhisperResponse = response.json().await.map_err(|e| {
                GenerationError::provider(
                    format!("Failed to parse Whisper response: {e}"),
                    None,
                    "openai-whisper",
                )
            })?;

            let text = whisper.text;
            let mut metadata = GenerationMetadata::new()
                .with_provider("openai-whisper")
                .with_model(model.clone())
                .with_duration(started_at.elapsed())
                .with_content_type("text/plain; charset=utf-8")
                .with_size_bytes(text.len() as u64);
            if let Some(lang) = whisper.language {
                metadata
                    .extra
                    .insert("language".into(), serde_json::Value::String(lang));
            }
            if let Some(secs) = whisper.duration {
                metadata = metadata.with_duration_seconds(secs);
            }
            // Store the transcript itself in extra metadata so consumers that
            // don't decode `data` bytes can still get at it cheaply.
            metadata
                .extra
                .insert("transcript".into(), serde_json::Value::String(text.clone()));

            info!(
                duration_ms = started_at.elapsed().as_millis(),
                model = %model,
                text_len = text.len(),
                "Whisper transcription completed"
            );

            let mut output = GenerationOutput::new(
                GenerationType::Transcription,
                GenerationData::bytes(text.into_bytes()),
            )
            .with_metadata(metadata);
            if let Some(id) = request.request_id {
                output = output.with_request_id(id);
            }
            Ok(output)
        })
    }

    fn name(&self) -> &str {
        "openai-whisper"
    }

    fn supported_types(&self) -> Vec<GenerationType> {
        vec![GenerationType::Transcription]
    }

    fn color(&self) -> &str {
        "#10a37f"
    }

    fn default_model(&self) -> Option<&str> {
        Some(&self.model)
    }
}

fn decode_data_url(rest: &str) -> GenerationResult<(Vec<u8>, String, String)> {
    // Format: `[<mime>][;base64],<payload>`
    let (header, payload) = rest.split_once(',').ok_or_else(|| {
        GenerationError::invalid_parameters(
            "Malformed data: URL — missing comma",
            Some("reference_audio".to_string()),
        )
    })?;
    let mut mime = "application/octet-stream".to_string();
    let mut is_base64 = false;
    let mut pieces = header.split(';');
    if let Some(first) = pieces.next() {
        let trimmed = first.trim();
        if !trimmed.is_empty() {
            mime = trimmed.to_string();
        }
    }
    for piece in pieces {
        if piece.trim() == "base64" {
            is_base64 = true;
        }
    }
    let bytes = if is_base64 {
        base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|e| {
                GenerationError::invalid_parameters(
                    format!("Failed to base64-decode audio data URL: {e}"),
                    Some("reference_audio".to_string()),
                )
            })?
    } else {
        payload.as_bytes().to_vec()
    };
    let extension = if mime == "audio/mpeg" {
        "mp3"
    } else {
        mime.rsplit('/').next().unwrap_or("bin")
    };
    Ok((bytes, format!("audio.{extension}"), mime))
}
