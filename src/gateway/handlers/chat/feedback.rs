//! Only the live chat engine can consume selection evidence.
use super::{Arc, ChatSendParams, SessionKey, SessionStore};
use crate::gateway::handlers::workbench::selection::{read_selection, SelectionGrant};
use aleph_protocol::workbench::selection::{Selection, WorkspaceFeedback};
use serde::Deserialize;
use serde_json::Value;

const DENIED: &str = "Workspace selection unavailable or expired";

fn decode(params: &Value) -> Result<(ChatSendParams, Option<Selection>), String> {
    let Some(object) = params.as_object() else {
        return Err("Missing or invalid params object".into());
    };
    if !params["message"].is_object() {
        return ChatSendParams::deserialize(params)
            .map(|p| (p, None))
            .map_err(|e| format!("Invalid params: {e}"));
    }
    if !object.keys().all(|k| {
        matches!(
            k.as_str(),
            "session_key"
                | "message"
                | "idempotency_key"
                | "stream"
                | "mode"
                | "expected_revision"
                | "project_id"
                | "exec_tier"
                | "model_override"
                | "channel"
        )
    }) || params.get("channel").is_some_and(|v| v != "gui:chat")
        || object.values().any(Value::is_null)
        || ["session_key", "idempotency_key"]
            .iter()
            .any(|k| !params[*k].as_str().is_some_and(|s| !s.trim().is_empty()))
    {
        return Err(DENIED.into());
    }
    let feedback = WorkspaceFeedback::deserialize(&params["message"]).map_err(|_| DENIED)?;
    if feedback.text.trim().is_empty() || feedback.text.trim_start().starts_with('/') {
        return Err(DENIED.into());
    }
    let mut normalized = params.clone();
    normalized["message"] = Value::String(feedback.text);
    let parsed = ChatSendParams::deserialize(normalized).map_err(|_| DENIED)?;
    Ok((parsed, Some(feedback.selection)))
}

/// Validate the original target before any session preparation or routing effects.
pub async fn decode_live_send(
    params: &Value,
    store: Arc<dyn SessionStore>,
) -> Result<(ChatSendParams, Option<PendingFeedback>), String> {
    let (parsed, source) = decode(params)?;
    let Some(source) = source else {
        return Ok((parsed, None));
    };
    let raw = parsed.agent.session_key.as_deref().ok_or(DENIED)?;
    let key = SessionKey::from_key_string(raw)
        .filter(|key| key.to_key_string() == raw)
        .ok_or(DENIED)?;
    let grant = read_selection(store, key, source, parsed.agent.project_id.clone())
        .await
        .map_err(|_| DENIED)?;
    let text = parsed.agent.input.clone();
    Ok((parsed, Some(PendingFeedback { grant, text })))
}

pub struct PendingFeedback {
    pub(in crate::gateway::handlers) grant: SelectionGrant,
    pub(in crate::gateway::handlers) text: String,
}

#[cfg(test)]
mod tests;
