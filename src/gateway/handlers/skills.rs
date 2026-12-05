//! Skills RPC Handlers — unified interface for skill management via `SkillSystem`.

use serde::Deserialize;
use serde_json::json;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::parse_params;
use crate::domain::skill::{PromptScope, SkillId};
use crate::skill::provider::{SkillAccess, SkillProviderError};
use crate::skill::{SkillConfigUpdate, SkillSystem};

/// Shared `SkillSystem` instance — delegates to the process-wide singleton.
pub(crate) fn shared_system() -> &'static SkillSystem {
    crate::skill::shared_skill_system()
}

/// Delegates to the latch that lives beside the singleton
/// (`crate::skill::ensure_shared_skill_system_initialized`), so this handler
/// module and the Hub's reconciliation share one first-init.
pub(crate) async fn ensure_shared_system_initialized() {
    crate::skill::ensure_shared_skill_system_initialized().await;
}

// ============================================================================
// skills.status
// ============================================================================

/// Observe the catalog without launching the provider.
pub async fn handle_status(request: JsonRpcRequest) -> JsonRpcResponse {
    status(request, SkillAccess::ObserveRunning).await
}

/// Refresh the catalog after an explicit administration action.
pub async fn handle_refresh(request: JsonRpcRequest) -> JsonRpcResponse {
    status(request, SkillAccess::Explicit).await
}

async fn status(request: JsonRpcRequest, access: SkillAccess) -> JsonRpcResponse {
    if let Some(provider) = crate::skill::provider::current() {
        let observation = crate::skill::management::Management::global(&provider)
            .observe_status(access)
            .await;
        let (entries, catalog, revision) = match observation {
            Ok((entries, revision)) => (entries, "ready", Some(revision)),
            Err(crate::skill::management::ManagementError::Provider(
                SkillProviderError::Dormant,
            )) => (vec![], "dormant", None),
            Err(crate::skill::management::ManagementError::Provider(
                SkillProviderError::Disabled,
            )) => (vec![], "disabled", None),
            Err(error) => {
                tracing::debug!(%error, "Skills catalog unavailable");
                (vec![], "unavailable", None)
            }
        };
        return JsonRpcResponse::success(
            request.id,
            json!({
                "skills": entries, "provider": provider.status(), "catalog": catalog,
                "catalog_revision": revision,
            }),
        );
    }
    ensure_shared_system_initialized().await;
    let entries = shared_system().full_status().await;
    JsonRpcResponse::success(request.id, json!({ "skills": entries }))
}

// ============================================================================
// skills.update
// ============================================================================

#[derive(Deserialize)]
pub struct UpdateParams {
    pub skill_id: String,
    pub enabled: Option<bool>,
    pub scope: Option<String>,
    pub api_key: Option<String>,
}

pub async fn handle_update(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: UpdateParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if params.skill_id.trim().is_empty() {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "skill_id must not be empty".to_string(),
        );
    }

    // Parse every parameter before mutating anything: an invalid scope must not
    // leave the skill half-updated.
    let scope = match params.scope.as_deref().map(str::to_lowercase) {
        None => None,
        Some(s) => match s.as_str() {
            "system" => Some(PromptScope::System),
            "tool" => Some(PromptScope::Tool),
            "standalone" => Some(PromptScope::Standalone),
            "disabled" => Some(PromptScope::Disabled),
            _ => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Invalid scope value".to_string(),
                )
            }
        },
    };

    if let Some(provider) = crate::skill::provider::current() {
        let updates = params
            .enabled
            .map(SkillConfigUpdate::SetEnabled)
            .into_iter()
            .chain(scope.map(SkillConfigUpdate::SetScope))
            .collect();
        let management = crate::skill::management::Management::global(&provider);
        return match management
            .update(&params.skill_id, updates, params.api_key)
            .await
        {
            Ok(entry) => JsonRpcResponse::success(request.id, json!({ "skill": entry })),
            Err(error) => management_error(request.id, error),
        };
    }
    if params.api_key.is_some() {
        return JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            "Skills credential storage is unavailable".to_string(),
        );
    }
    ensure_shared_system_initialized().await;

    let skill_id = SkillId::new(&params.skill_id);
    let system = shared_system();

    if let Some(enabled) = params.enabled {
        if let Err(e) = system
            .update_config(&skill_id, SkillConfigUpdate::SetEnabled(enabled))
            .await
        {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to update config: {e}"),
            );
        }
    }

    if let Some(scope) = scope {
        if let Err(e) = system
            .update_config(&skill_id, SkillConfigUpdate::SetScope(scope))
            .await
        {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to update scope: {e}"),
            );
        }
    }

    // Return updated status for this skill
    let entries = system.full_status().await;
    match entries
        .into_iter()
        .find(|e| e.id.as_str() == params.skill_id)
    {
        Some(entry) => JsonRpcResponse::success(request.id, json!({ "skill": entry })),
        None => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            "Skill not found after update".to_string(),
        ),
    }
}

// ============================================================================
// skills.install_dep
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct InstallDepParams {
    pub skill_id: String,
    pub spec_id: Option<String>,
}

pub async fn handle_install_dep(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: InstallDepParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if let Some(provider) = crate::skill::provider::current() {
        let management = crate::skill::management::Management::global(&provider);
        return match management
            .install_dependency(&params.skill_id, params.spec_id.as_deref())
            .await
        {
            Ok((result, skill)) => {
                JsonRpcResponse::success(request.id, json!({"result": result, "skill": skill}))
            }
            Err(error) => management_error(request.id, error),
        };
    }
    ensure_shared_system_initialized().await;

    let skill_id = SkillId::new(&params.skill_id);
    let system = shared_system();

    let result = system
        .install_dependency(&skill_id, params.spec_id.as_deref())
        .await;

    let entries = system.full_status().await;
    let skill = entries
        .into_iter()
        .find(|e| e.id.as_str() == params.skill_id);

    // Convert the typed Result into the existing wire-format
    // `{result, skill}` JSON shape via the legacy `InstallResult` adapter
    // so RPC consumers do not see a breaking change.
    let result_json: crate::skill::InstallResult = result.into();

    JsonRpcResponse::success(
        request.id,
        json!({
            "result": result_json,
            "skill": skill,
        }),
    )
}

// ============================================================================
// skills.remove
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct RemoveParams {
    pub skill_id: String,
}

pub async fn handle_remove(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: RemoveParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if let Some(provider) = crate::skill::provider::current() {
        let management = crate::skill::management::Management::global(&provider);
        return match management.remove(&params.skill_id).await {
            Ok(()) => JsonRpcResponse::success(request.id, json!({ "ok": true })),
            Err(error) => management_error(request.id, error),
        };
    }
    ensure_shared_system_initialized().await;

    let skill_id = SkillId::new(&params.skill_id);
    match shared_system().remove_skill(&skill_id).await {
        Ok(removed) => JsonRpcResponse::success(request.id, json!({ "ok": removed })),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to remove skill: {e}"),
        ),
    }
}

fn management_error(
    id: Option<serde_json::Value>,
    error: crate::skill::management::ManagementError,
) -> JsonRpcResponse {
    use crate::skill::management::ManagementError;
    let code = match error {
        ManagementError::Missing(_) => -32004,
        ManagementError::SourceManaged
        | ManagementError::NoCredential
        | ManagementError::EmptyCredential => INVALID_PARAMS,
        _ => INTERNAL_ERROR,
    };
    JsonRpcResponse::error(id, code, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_update_params() {
        let json = json!({"skill_id": "test:skill", "enabled": false});
        let params: UpdateParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.skill_id, "test:skill");
        assert_eq!(params.enabled, Some(false));
    }

    #[test]
    fn test_install_dep_params() {
        let json = json!({"skill_id": "test:skill", "spec_id": "brew-pkg"});
        let params: InstallDepParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.skill_id, "test:skill");
        assert_eq!(params.spec_id, Some("brew-pkg".to_string()));
    }

    #[test]
    fn test_remove_params() {
        let json = json!({"skill_id": "test:skill"});
        let params: RemoveParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.skill_id, "test:skill");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn rpc_shares_skill_system_with_global_singleton() {
        // Both accessors must return the same `&'static SkillSystem` instance.
        // Pointer-equality is race-free; an earlier `version`-comparison form
        // flaked when a parallel test called `init()` between the two reads.
        let rpc: *const _ = shared_system();
        let global: *const _ = crate::skill::shared_skill_system();
        assert!(
            std::ptr::eq(rpc, global),
            "shared_system() must return the same singleton as shared_skill_system()"
        );
    }
}
