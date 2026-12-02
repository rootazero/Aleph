use aleph_voice_provider_ipc::{SttConfig, Transcript};
use tracing::debug;

pub(super) async fn transcribe_bytes(
    bytes: bytes::Bytes,
    filename: &str,
    mime: &str,
    language: Option<&str>,
    config: &SttConfig,
) -> Result<Transcript, String> {
    // `Body::from(Bytes)` is zero-copy; the explicit length keeps the
    // multipart part Content-Length'd like `Part::bytes` would.
    let len = bytes.len() as u64;
    let file_part = reqwest::multipart::Part::stream_with_length(reqwest::Body::from(bytes), len)
        .file_name(filename.to_string())
        .mime_str(mime)
        .map_err(|e| format!("Invalid MIME type: {e}"))?;

    let mut form = reqwest::multipart::Form::new()
        .part("file", file_part)
        .text("response_format", "json");
    // Empty model = let the server's default decide (BYO endpoints).
    if !config.model.is_empty() {
        form = form.text("model", config.model.clone());
    }
    if let Some(lang) = language.filter(|l| !l.is_empty()) {
        form = form.text("language", lang.to_string());
    }
    // Vocabulary bias. `prompt` is the OpenAI-documented decoder hint every
    // Whisper-dialect server accepts (and BYO servers that don't simply ignore
    // the extra multipart field), so the user's proper nouns get recognized
    // rather than regex-replaced after the fact.
    if !config.vocabulary.is_empty() {
        form = form.text("prompt", config.vocabulary.clone());
    }

    let url = format!(
        "{}/audio/transcriptions",
        config.base_url.trim_end_matches('/')
    );
    debug!(url = %url, model = %config.model, "Sending Whisper transcription request");

    let client = aleph_generation_api::http::voice_http_client(std::time::Duration::from_secs(
        config.timeout_seconds.max(1),
    ))
    .map_err(|e| format!("Whisper client initialization failed: {e}"))?;
    let mut req = client.post(&url).multipart(form);
    // Empty key = unauthenticated endpoint, no Authorization header.
    if !config.api_key.is_empty() {
        req = req.bearer_auth(&config.api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Whisper API request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Whisper API error {status}: {body}"));
    }

    resp.json()
        .await
        .map_err(|e| format!("Failed to parse Whisper response: {e}"))
}
