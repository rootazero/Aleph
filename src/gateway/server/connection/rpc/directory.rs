use super::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use serde_json::{json, Value};

pub(super) fn handles(req: &JsonRpcRequest) -> bool {
    matches!(
        req.method.as_str(),
        "sessions.directory" | "sessions.set_project_root"
    )
}

pub(super) fn receipt(response: &JsonRpcResponse) -> Option<Value> {
    if let Some(error) = &response.error {
        return (error.code == INTERNAL_ERROR && error.message == "created_but_binding_unknown")
            .then(|| json!({"error":error.message}));
    }
    let result = response.result.as_ref()?;
    Some(json!({
        "revision":result["revision"],
        "error":result["error"],
        "confirmation":result["confirmation"],
    }))
}

pub(super) fn inspect(req: &JsonRpcRequest) -> JsonRpcRequest {
    let key = req.params.as_ref().and_then(|p| p.get("session_key"));
    JsonRpcRequest::new(
        "sessions.directory",
        Some(json!({"session_key":key, "action":"inspect"})),
        req.id.clone(),
    )
}

pub(super) fn project(req: &JsonRpcRequest, receipt: Value, current: String) -> String {
    let Ok(mut response) = serde_json::from_str::<JsonRpcResponse>(&current) else {
        return current;
    };
    let Some(view) = response.result.as_mut() else {
        return current;
    };
    let restricted = view["state"] == "restricted";
    if req.method == "sessions.set_project_root" {
        if restricted {
            response = JsonRpcResponse::error(req.id.clone(), INVALID_PARAMS, "restricted");
        } else {
            let selected = matches!(view["state"].as_str(), Some("selected" | "unavailable"));
            *view = json!({
                "updated":true,
                "session_key":req.params.as_ref().and_then(|p| p.get("session_key")),
                "project_root":selected.then(|| &view["cwd"]),
            });
        }
    } else if !restricted {
        if let Some(code) = receipt["error"].as_str() {
            if code == "created_but_binding_unknown" {
                response = JsonRpcResponse::error(req.id.clone(), INTERNAL_ERROR, code);
            } else {
                view["error"] = json!(code);
                if view["revision"] == receipt["revision"] && receipt["confirmation"].is_string() {
                    view["confirmation"] = receipt["confirmation"].clone();
                }
            }
        }
    }
    serde_json::to_string(&response).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_cas_legacy_replay_tracks_reset_and_refuses_restricted_paths() {
        let req = JsonRpcRequest::with_id(
            "sessions.set_project_root",
            Some(json!({"session_key":"s", "project_root":"/old"})),
            json!(7),
        );
        let saved = receipt(&JsonRpcResponse::success(
            None,
            json!({"session_key":"s", "project_root":"/old", "updated":true}),
        ))
        .unwrap();
        assert!(!saved.to_string().contains("/old"));
        let replay = |state, cwd| {
            let live = JsonRpcResponse::success(
                req.id.clone(),
                json!({"state":state,"revision":4,"cwd":cwd}),
            );
            let result = project(&req, saved.clone(), serde_json::to_string(&live).unwrap());
            serde_json::from_str::<Value>(&result).unwrap()
        };
        assert_eq!(replay("selected", "/new")["result"]["project_root"], "/new");
        assert_eq!(
            replay("default", "/default")["result"],
            json!({"session_key":"s", "project_root":null, "updated":true})
        );
        let restricted = replay("restricted", "/hidden");
        assert_eq!(restricted["error"]["message"], "restricted");
        assert!(!restricted.to_string().contains("/hidden"));
    }

    #[test]
    fn directory_cas_offer_replay_requires_the_same_authorized_revision() {
        let req = JsonRpcRequest::with_id("sessions.directory", None, json!(3));
        let saved = receipt(&JsonRpcResponse::success(
            None,
            json!({
                "revision": 4, "error":"not_found", "confirmation":"offer",
                "cwd":"/old", "project_root":"/old", "suggestions":["/old/a"]
            }),
        ))
        .unwrap();
        assert!(!saved.to_string().contains("/old"));
        for (revision, state, expected) in [
            (4, "default", Some("offer")),
            (5, "selected", None),
            (4, "restricted", None),
        ] {
            let current = JsonRpcResponse::success(
                req.id.clone(),
                json!({"revision":revision,"state":state}),
            );
            let replay = project(
                &req,
                saved.clone(),
                serde_json::to_string(&current).unwrap(),
            );
            let response: JsonRpcResponse = serde_json::from_str(&replay).unwrap();
            let view = response.result.unwrap();
            assert_eq!(view["confirmation"].as_str(), expected);
            assert_eq!(view["error"].is_null(), state == "restricted");
        }
    }

    #[test]
    fn directory_cas_retry_preserves_partial_outcome_and_live_denial() {
        let req = JsonRpcRequest::with_id("sessions.directory", None, json!(2));
        let partial = JsonRpcResponse::error(None, INTERNAL_ERROR, "created_but_binding_unknown");
        let saved = receipt(&partial).unwrap();
        let live =
            JsonRpcResponse::success(req.id.clone(), json!({"revision":2,"state":"default"}));
        let retry = project(&req, saved.clone(), serde_json::to_string(&live).unwrap());
        let replay: JsonRpcResponse = serde_json::from_str(&retry).unwrap();
        assert_eq!(replay.id, req.id);
        assert_eq!(replay.error.unwrap().message, "created_but_binding_unknown");
        let denied = serde_json::to_string(&JsonRpcResponse::error(
            req.id.clone(),
            super::super::RESOURCE_NOT_FOUND,
            "not found",
        ))
        .unwrap();
        assert_eq!(project(&req, saved, denied.clone()), denied);
    }
}
