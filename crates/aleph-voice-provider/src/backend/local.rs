use std::time::Duration;

use aleph_generation_api::{
    GenerationData, GenerationError, GenerationOutput, GenerationRequest, GenerationResult,
    GenerationType,
};
use aleph_voice_provider_ipc::BackendConfig;

pub(super) async fn generate(
    config: &BackendConfig,
    request: GenerationRequest,
) -> GenerationResult<GenerationOutput> {
    if request.generation_type != GenerationType::Speech {
        return Err(GenerationError::unsupported_generation_type(
            request.generation_type.to_string(),
            &config.name,
        ));
    }
    let base_url = config
        .base_url
        .as_deref()
        .unwrap_or("http://127.0.0.1:8000/v1")
        .trim_end_matches('/');
    let api_key = config.api_key.as_deref().unwrap_or_default();
    let model = config.default_model.as_deref().unwrap_or_default();
    let client = super::http::voice_http_client(Duration::from_secs(
        config.timeout_seconds.unwrap_or(120).max(1),
    ))
    .map_err(|e| GenerationError::network(format!("Voice client initialization failed: {e}")))?;
    let voice = request
        .params
        .voice
        .clone()
        .unwrap_or_else(|| config.default_voice.clone().unwrap_or_default());
    let format = request
        .params
        .format
        .clone()
        .unwrap_or_else(|| String::new());

    // Only carry the fields that are actually configured — the BYO server's
    // own defaults decide the rest.
    let mut body = serde_json::json!({ "input": request.prompt });
    if !model.is_empty() {
        body["model"] = serde_json::Value::String(model.to_owned());
    }
    if !voice.is_empty() {
        body["voice"] = serde_json::Value::String(voice);
    }
    if !format.is_empty() {
        body["response_format"] = serde_json::Value::String(format.clone());
    }

    // No per-request timeout: the client-level deadline (built from the
    // entry's `timeout_seconds`) governs — a per-request 60 s here would
    // silently override a user-raised cap for slow BYO synth.
    let mut req = client.post(format!("{base_url}/audio/speech")).json(&body);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| GenerationError::provider(format!("request: {e}"), None, "local"))?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(GenerationError::provider(
            format!("HTTP {status}: {body}"),
            Some(status.as_u16()),
            "local",
        ));
    }
    let content_type = if let Some(ct) = resp.headers().get("content-type") {
        ct.to_str().unwrap_or("audio/ogg").to_string()
    } else {
        match format.as_str() {
            "wav" => "audio/wav".to_string(),
            "mp3" => "audio/mpeg".to_string(),
            "flac" => "audio/flac".to_string(),
            "aac" => "audio/aac".to_string(),
            "pcm" => "audio/pcm".to_string(),
            "" => "audio/mpeg".to_string(),
            _ => "audio/ogg".to_string(),
        }
    };
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| GenerationError::provider(format!("body: {e}"), None, "local"))?;
    let mut output = GenerationOutput::new(
        GenerationType::Speech,
        GenerationData::Bytes(bytes.to_vec()),
    );
    output.metadata.content_type = Some(content_type);
    Ok(output)
}
