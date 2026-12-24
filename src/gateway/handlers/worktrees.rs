//! Both transports use the authenticated Capability ingress.
use super::HandlerRegistry;
use crate::capability::worktrees::{invoke_rpc, WorktreeCommand};
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, PERMISSION_DENIED,
    RESOURCE_NOT_FOUND, REVISION_CONFLICT,
};
use aleph_protocol::worktrees::WorktreeError;
use serde_json::{json, Value};

pub fn register(registry: &mut HandlerRegistry) {
    for method in [
        "worktrees.archive",
        "worktrees.changes",
        "worktrees.create",
        "worktrees.diff",
        "worktrees.get",
        "worktrees.list",
        "worktrees.merge",
        "worktrees.preview.list",
        "worktrees.preview.start",
        "worktrees.preview.stop",
        "worktrees.preview.viewer",
        "worktrees.reconcile",
        "worktrees.refresh",
        "worktrees.rename",
        "worktrees.remove",
        "worktrees.restore",
        "worktrees.reviews",
        "worktrees.sessions.create",
        "worktrees.settings.get",
        "worktrees.settings.set",
    ] {
        registry.register(method, handle);
    }
}

fn command(method: &str, params: Option<Value>) -> Result<WorktreeCommand, WorktreeError> {
    let Some(Value::Object(mut input)) = params else {
        return Err(WorktreeError::InvalidRequest);
    };
    // The operation journal and revision checks must see the domain request only.
    input.remove("idempotency_key");
    let action = method
        .strip_prefix("worktrees.")
        .ok_or(WorktreeError::InvalidRequest)?
        .replace('.', "_");
    if input
        .insert("action".into(), Value::String(action))
        .is_some()
    {
        return Err(WorktreeError::InvalidRequest);
    }
    serde_json::from_value(Value::Object(input)).map_err(|_| WorktreeError::InvalidRequest)
}

async fn handle(request: JsonRpcRequest) -> JsonRpcResponse {
    let result = match command(&request.method, request.params) {
        Ok(command) => invoke_rpc(command).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        Err(error) => {
            let (code, message) = match error {
                WorktreeError::Forbidden => (PERMISSION_DENIED, "worktree access denied"),
                WorktreeError::NotFound => (RESOURCE_NOT_FOUND, "worktree not found"),
                WorktreeError::Conflict => (REVISION_CONFLICT, "worktree conflict"),
                WorktreeError::InvalidRequest => (INVALID_PARAMS, "invalid worktree request"),
                WorktreeError::IsolationUnavailable => {
                    (INTERNAL_ERROR, "browser isolation unavailable")
                }
                WorktreeError::Storage => (INTERNAL_ERROR, "worktree service unavailable"),
            };
            JsonRpcResponse::error_with_data(request.id, code, message, json!(error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_lifecycle_guards_rpc_only_accepts_bound_parameters() {
        let input = json!({"id":"tree","operation_id":"op","revision":7});
        for method in [
            "worktrees.archive",
            "worktrees.restore",
            "worktrees.merge",
            "worktrees.remove",
        ] {
            assert!(command(method, Some(input.clone())).is_ok());
            for field in [
                "actor",
                "path",
                "branch",
                "target_commit",
                "creator_id",
                "force",
                "action",
            ] {
                let mut forged = input.clone();
                forged[field] = json!("spoof");
                assert!(command(method, Some(forged)).is_err());
            }
            let mut confirm = input.clone();
            confirm["ticket"] = json!("token");
            assert_eq!(
                command(method, Some(confirm)).is_ok(),
                matches!(method, "worktrees.merge" | "worktrees.remove")
            );
        }
    }

    #[test]
    fn worktree_preview_ownership_rpc_rejects_profile_or_process_overrides() {
        let request = json!({"id":"tree", "operation":{"action":"list"}});
        assert!(matches!(
            command("worktrees.preview.viewer", Some(request.clone())),
            Ok(WorktreeCommand::PreviewViewer(_))
        ));
        for key in ["profile", "scope", "principal", "pid"] {
            let mut input = request.clone();
            input[key] = json!(1);
            assert!(command("worktrees.preview.viewer", Some(input)).is_err());
        }
        assert!(command(
            "worktrees.preview.stop",
            Some(json!({"id":"tree", "operation_id":"stop", "pid":123}))
        )
        .is_err());
    }

    #[test]
    fn worktree_changes_rpc_round_trips_only_core_assigned_file_ids() {
        for (method, input) in [
            (
                "worktrees.changes",
                json!({"id":"a","revision":3,"cursor":"g:64"}),
            ),
            (
                "worktrees.diff",
                json!({"id":"a","generation":"g","file_id":"f","cursor":1024}),
            ),
        ] {
            let mut params = input.clone();
            params["idempotency_key"] = json!("transport");
            let parsed = command(method, Some(params)).unwrap();
            let mut wire = json!(parsed);
            assert_eq!(
                wire.as_object_mut().unwrap().remove("action").unwrap(),
                method.strip_prefix("worktrees.").unwrap()
            );
            assert_eq!(wire, input);
            wire["path"] = json!("other");
            assert_eq!(
                command(method, Some(wire)).unwrap_err(),
                WorktreeError::InvalidRequest
            );
        }
    }

    #[test]
    fn worktree_session_scope_rpc_accepts_only_id_and_operation() {
        let input = json!({"id":"task", "operation_id":"second"});
        assert!(matches!(
            command("worktrees.sessions.create", Some(input.clone())),
            Ok(WorktreeCommand::SessionsCreate(_))
        ));
        for field in ["session_key", "actor", "project_root", "worktree_id"] {
            let mut forged = input.clone();
            forged[field] = json!("spoof");
            assert!(command("worktrees.sessions.create", Some(forged)).is_err());
        }
    }

    #[test]
    fn worktree_rpc_rejects_overridden_identity_and_action() {
        let request = json!({"project_id": "room", "operation_id": "op", "title": "Test"});
        assert!(matches!(
            command("worktrees.create", Some(request.clone())),
            Ok(WorktreeCommand::Create(_))
        ));
        for field in ["creator_id", "actor", "action", "repository", "cwd"] {
            let mut forged = request.clone();
            forged[field] = json!("spoof");
            assert_eq!(
                command("worktrees.create", Some(forged)).unwrap_err(),
                WorktreeError::InvalidRequest
            );
        }
        assert!(command(
            "worktrees.get",
            Some(json!({"worktree_id":"id", "path":"/tmp"}))
        )
        .is_err());
    }
}
