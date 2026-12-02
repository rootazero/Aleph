use aleph_generation_api::{GenerationError, GenerationResult, VoiceInfo};

/// Try to fetch voices from a provider's API endpoint. An empty `api_key` means
/// an unauthenticated endpoint — send no `Authorization` header at all rather
/// than an empty bearer, which some servers reject outright.
pub(crate) async fn fetch(url: String, api_key: String) -> GenerationResult<Vec<VoiceInfo>> {
    let result = fetch_inner(&url, &api_key).await;
    result.map_err(|message| GenerationError::provider(message, None, "voice_catalog"))
}

async fn fetch_inner(url: &str, api_key: &str) -> Result<Vec<VoiceInfo>, String> {
    let client = reqwest::Client::new();
    let mut req = client.get(url).timeout(std::time::Duration::from_secs(5));
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("GET {url} failed: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(format!("GET {url} returned HTTP {status}"));
    }

    // Try OpenAI-style response: { "voices": [...] } or direct array
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("GET {url}: failed to parse JSON body: {e}"))?;

    // Format: { "voices": [{ "voice_id": "...", "name": "..." }] }
    if let Some(arr) = body.get("voices").and_then(|v| v.as_array()) {
        let voices: Vec<VoiceInfo> = arr
            .iter()
            .filter_map(|v| {
                let id = v.get("voice_id").or(v.get("id"))?.as_str()?;
                let name = v.get("name").and_then(|n| n.as_str()).unwrap_or(id);
                let gender = v
                    .get("gender")
                    .and_then(|g| g.as_str())
                    .unwrap_or("neutral");
                let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("");
                Some(VoiceInfo {
                    id: id.to_string(),
                    name: name.to_string(),
                    gender: gender.to_string(),
                    description: desc.to_string(),
                })
            })
            .collect();
        return Ok(voices);
    }

    // Format: direct array [{ "id": "...", "name": "..." }]
    if let Some(arr) = body.as_array() {
        let voices: Vec<VoiceInfo> = arr
            .iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
        if !voices.is_empty() {
            return Ok(voices);
        }
    }

    Err(format!("GET {url}: response contains no voices array"))
}
