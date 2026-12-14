//! Vault secret CRUD over JSON-RPC.
//!
//! Mirrors the HTTP `/v1/admin/secrets` surface so thin clients can
//! manage vault entries without going through the policy/HTTP layer.
//! All operations route through `SharedTokenManager` just like the
//! HTTP path — the auth token still acts as the AES-GCM master key.
//!
//! RPCs:
//! - `secrets.list` → `{ secrets: [String] }` (names only; never values)
//! - `secrets.set` (params: `{ key, value }`) → `{ key }`
//! - `secrets.delete` (params: `{ key }`) → `{ deleted: true }` or `-32004`
//! - `secrets.verify` (params: `{ key }`) → `{ key, bytes, present }`
//! - `secrets.providers` → `{ providers: [{ key, type, builtin }] }`
//!   (exactly one entry since the 2026-09-05 audit pass — see
//!   [`handle_secrets_providers`])
//!
//! Values are intentionally never returned over the wire — `verify`
//! reports presence + byte length only. Use the local `aleph-server
//! secret` CLI (`LockOnly` path) when the raw value is needed.

use super::auth::AuthContext;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::secrets::validate_secret_name;
use crate::sync_primitives::Arc;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;
const NOT_FOUND: i32 = -32004;

/// Keep the write and all dependent revocations alive if the requester disconnects.
pub(crate) async fn change_secret(
    vault: &Arc<crate::gateway::security::SharedTokenManager>,
    key: &str,
    value: Option<String>,
) -> Result<bool, String> {
    let vault = vault.clone();
    let key = key.to_owned();
    tokio::spawn(async move {
        let config = match vault.generation.get() {
            Some(source) if key.starts_with("gen:") => Some(source.lock_config().await?),
            _ => None,
        };
        // Serialize from before the vault commit through publication with provider
        // CRUD and OAuth renewal. Never replay a value captured before the lock.
        let llm = match vault.connections.get() {
            Some(saved) if key.starts_with("ai:") => Some(saved.lock_llm_config().await?),
            _ => None,
        };
        let name = key.to_owned();
        let manager = vault.clone();
        let changed = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let commit = || {
                match value.as_deref() {
                    Some(value) => manager.store_secret(&name, value).map(|()| true),
                    None => manager.delete_secret(&name),
                }
                .map_err(|e| e.to_string())
            };
            if let (Some((mut cfg, registry)), Some(provider)) = (llm, name.strip_prefix("ai:")) {
                return change_llm_secret(
                    &mut cfg,
                    registry.as_deref(),
                    provider,
                    value.as_deref(),
                    commit,
                );
            }
            let changed = commit()?;
            if let (Some(config), Some(source)) = (config, manager.generation.get()) {
                source
                    .reconcile(&config, &manager)
                    .map_err(|_| "Generation credential committed but publication failed")?;
            }
            Ok(changed)
        })
        .await
        .map_err(|_| "Secret mutation task failed")??;
        if changed {
            reconcile_secret(&vault, &key).await?;
        }
        Ok(changed)
    })
    .await
    .map_err(|_| "Secret reconciliation task failed")?
}

fn change_llm_secret(
    cfg: &mut crate::Config,
    registry: Option<&crate::thinker::MultiProviderRegistry>,
    name: &str,
    value: Option<&str>,
    commit: impl FnOnce() -> Result<bool, String>,
) -> Result<bool, String> {
    // Unconfigured names (including OAuth metadata) do not own an env-only route.
    let Some(saved) = cfg.providers.get_mut(name) else {
        return commit();
    };
    let prepared = value
        .filter(|key| registry.is_some() && saved.enabled && !key.trim().is_empty())
        .map(|key| {
            let mut input = saved.clone();
            input.api_key = Some(key.to_owned());
            crate::providers::create_provider(name, input)
        });
    if !commit()? {
        return Ok(false);
    }
    // A stale runtime-only key must never outlive a committed vault mutation.
    saved.api_key = None;
    let Some(registry) = registry else {
        saved.verified = false;
        return Ok(true);
    };
    let revision = || {
        registry
            .provider_binding(name)
            .map(|binding| binding.revision)
    };
    let previous = revision();
    let publication = match prepared {
        Some(Ok(provider)) => {
            let promote =
                previous.is_none() && cfg.general.default_provider.as_deref() == Some(name);
            registry.install_committed(name, provider, promote)
        }
        Some(Err(error)) => {
            registry.withdraw(name);
            Err(error)
        }
        None => {
            registry.withdraw(name);
            Ok(())
        }
    };
    saved.verified &= previous.is_some() && previous == revision();
    publication.map_err(|_| "LLM credential committed but publication failed")?;
    Ok(true)
}

pub(crate) async fn reconcile_secret(
    vault: &Arc<crate::gateway::security::SharedTokenManager>,
    key: &str,
) -> Result<(), &'static str> {
    if let Some(saved) = vault.connections.get() {
        saved.reconcile(vault, key).await?;
    }
    if let Some(registry) = crate::gateway::event_emitter::origin_fanout::channel_registry() {
        registry.refresh_feishu_after_secret_change(key).await?;
    }
    Ok(())
}

pub async fn handle_secrets_list(
    request: JsonRpcRequest,
    ctx: Arc<AuthContext>,
) -> JsonRpcResponse {
    match ctx.shared_token_mgr.list_secret_names() {
        Ok(mut names) => {
            names.sort();
            JsonRpcResponse::success(request.id, json!({ "secrets": names }))
        }
        Err(e) => {
            warn!(error = %e, "secrets.list failed");
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("list failed: {e}"))
        }
    }
}

#[derive(Debug, Deserialize)]
struct SetParams {
    key: String,
    value: String,
}

pub async fn handle_secrets_set(request: JsonRpcRequest, ctx: Arc<AuthContext>) -> JsonRpcResponse {
    let params: SetParams = match request
        .params
        .as_ref()
        .map(|p| serde_json::from_value::<SetParams>(p.clone()))
    {
        Some(Ok(p)) => p,
        Some(Err(e)) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "missing params: key, value",
            );
        }
    };

    let key = match validate_secret_name(&params.key) {
        Ok(k) => k,
        Err(e) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, e),
    };
    if params.value.is_empty() {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "value cannot be empty");
    }

    match change_secret(&ctx.shared_token_mgr, &key, Some(params.value)).await {
        Ok(_) => {
            // Vault writes are the highest-privilege mutation on the admin
            // surface; they used to leave no forensic row. The audit entry
            // records the key NAME only — never the value.
            if let Some(log) = crate::security::audit::global() {
                log.log(crate::security::audit::AuditEntry::authority_change(
                    crate::gateway::caller_identity::current_caller_user(),
                    format!("secrets.set: stored key '{key}'"),
                ))
                .await;
            }
            JsonRpcResponse::success(request.id, json!({ "key": key }))
        }
        Err(e) => {
            warn!(error = %e, key = %key, "secrets.set failed");
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("store failed: {e}"))
        }
    }
}

#[derive(Debug, Deserialize)]
struct KeyOnlyParams {
    key: String,
}

pub async fn handle_secrets_delete(
    request: JsonRpcRequest,
    ctx: Arc<AuthContext>,
) -> JsonRpcResponse {
    let params: KeyOnlyParams = match request
        .params
        .as_ref()
        .map(|p| serde_json::from_value::<KeyOnlyParams>(p.clone()))
    {
        Some(Ok(p)) => p,
        Some(Err(e)) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "missing params: key"),
    };

    let key = match validate_secret_name(&params.key) {
        Ok(k) => k,
        Err(e) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, e),
    };

    match change_secret(&ctx.shared_token_mgr, &key, None).await {
        Ok(true) => {
            if let Some(log) = crate::security::audit::global() {
                log.log(crate::security::audit::AuditEntry::authority_change(
                    crate::gateway::caller_identity::current_caller_user(),
                    format!("secrets.delete: deleted key '{key}'"),
                ))
                .await;
            }
            JsonRpcResponse::success(request.id, json!({ "deleted": true, "key": key }))
        }
        Ok(false) => JsonRpcResponse::error(request.id, NOT_FOUND, format!("no secret: {key}")),
        Err(e) => {
            warn!(error = %e, key = %key, "secrets.delete failed");
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("delete failed: {e}"))
        }
    }
}

pub async fn handle_secrets_verify(
    request: JsonRpcRequest,
    ctx: Arc<AuthContext>,
) -> JsonRpcResponse {
    let params: KeyOnlyParams = match request
        .params
        .as_ref()
        .map(|p| serde_json::from_value::<KeyOnlyParams>(p.clone()))
    {
        Some(Ok(p)) => p,
        Some(Err(e)) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "missing params: key"),
    };

    let key = match validate_secret_name(&params.key) {
        Ok(k) => k,
        Err(e) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, e),
    };

    match ctx.shared_token_mgr.get_secret(&key) {
        Ok(Some(secret)) => JsonRpcResponse::success(
            request.id,
            json!({
                "key": key,
                "bytes": secret.expose().len(),
                "present": true,
            }),
        ),
        Ok(None) => JsonRpcResponse::error(request.id, NOT_FOUND, format!("no secret: {key}")),
        Err(e) => {
            warn!(error = %e, key = %key, "secrets.verify failed");
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("verify failed: {e}"))
        }
    }
}

/// Surface the configured provider catalogue. The external-provider plugin
/// point was removed in the 2026-09-05 audit pass (secrets I-3 — the trait
/// never grew a `get_secret`, so a configured provider could never resolve
/// anything); what remains is the truth: the built-in local vault. The
/// response shape is kept so existing clients keep parsing.
pub async fn handle_secrets_providers(
    request: JsonRpcRequest,
    _ctx: Arc<AuthContext>,
) -> JsonRpcResponse {
    let providers: Vec<serde_json::Value> = vec![
        // The built-in local vault is implicit — always listed first so
        // the response is never empty even on a fresh install.
        json!({ "key": "local", "type": "local_vault", "builtin": true }),
    ];
    JsonRpcResponse::success(request.id, json!({ "providers": providers }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn llm_vault_commit_controls_revocation_even_when_rebuild_fails() {
        use crate::providers::{adapter::RequestPayload, create_mock_provider};
        use crate::thinker::MultiProviderRegistry;
        let mut cfg = crate::Config::default();
        let mut input = crate::ProviderConfig::test_config("gpt-4o");
        input.protocol = Some("missing-fixture-protocol".into());
        input.verified = true;
        cfg.providers.insert("fixture".into(), input);
        let registry = MultiProviderRegistry::new("fixture".into(), create_mock_provider());
        let cached = registry.provider_binding("fixture").unwrap();
        let change = |cfg: &mut crate::Config, commit| {
            change_llm_secret(cfg, Some(&registry), "fixture", Some("next"), || commit)
        };
        assert!(change(&mut cfg, Err("store failed".into())).is_err());
        assert!(cfg.providers["fixture"].verified);
        assert_eq!(
            registry.provider_binding("fixture").unwrap().revision,
            cached.revision
        );
        assert_eq!(
            change(&mut cfg, Ok(true)).unwrap_err(),
            "LLM credential committed but publication failed"
        );
        assert!(!cfg.providers["fixture"].verified);
        assert!(cfg.providers["fixture"].api_key.is_none());
        assert!(registry.provider_binding("fixture").is_none());
        assert!(matches!(
            cached.provider.process(RequestPayload::new(&[])).await,
            Err(crate::error::AlephError::PermissionDenied { .. })
        ));
        cfg.providers.get_mut("fixture").unwrap().enabled = false;
        assert!(change(&mut cfg, Ok(true)).unwrap());
        assert!(registry.provider_binding("fixture").is_none());
    }

    #[test]
    fn validate_rejects_empty_and_invalid() {
        assert!(validate_secret_name("").is_err());
        assert!(validate_secret_name("   ").is_err());
        assert!(validate_secret_name("bad name").is_err());
        assert!(validate_secret_name("bad/name").is_err());
    }

    #[test]
    fn validate_accepts_allowed_chars() {
        assert_eq!(
            validate_secret_name("openai.api-key_1").unwrap(),
            "openai.api-key_1"
        );
        assert_eq!(
            validate_secret_name("  trimmed:value  ").unwrap(),
            "trimmed:value"
        );
    }

    #[test]
    fn validate_rejects_overlength() {
        let oversized = "a".repeat(129);
        assert!(validate_secret_name(&oversized).is_err());
    }
}
