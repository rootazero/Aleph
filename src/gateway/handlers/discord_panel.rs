//! Discord Control Plane Panel Handlers
//!
//! RPC handlers that connect the Panel to the selected Discord instance's
//! REST client.
//!
//! Methods:
//!
//! | RPC Method                  | Description                          |
//! |-----------------------------|--------------------------------------|
//! | `discord.validate_token`    | Validate a bot token against the API |
//! | `discord.list_guilds`       | List guilds the bot is in            |
//! | `discord.list_channels`     | List channels in a guild             |
//! | `discord.audit_permissions` | Audit bot permissions in a guild     |

use crate::sync_primitives::Arc;
use serde_json::{json, Value};
use tracing::debug;

use crate::gateway::channel::{ChannelId, ChannelStatus};
use crate::gateway::channel_registry::ChannelRegistry;
use crate::gateway::interfaces::discord::{api, DiscordChannel};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Default channel ID for Discord when none is specified.
const DEFAULT_CHANNEL_ID: &str = "discord";

/// Minimum acceptable length for a Discord bot token.
const MIN_TOKEN_LENGTH: usize = 50;

/// Borrow the running instance's authenticated REST client without holding its lock over I/O.
async fn connected_discord_http(
    registry: &ChannelRegistry,
    instance_id: &str,
) -> Result<Arc<serenity::http::Http>, (i32, String)> {
    let handle = registry
        .get(&ChannelId::new(instance_id))
        .await
        .ok_or_else(|| {
            (
                INVALID_PARAMS,
                format!("Channel '{instance_id}' not found in registry"),
            )
        })?;
    let channel = handle.read().await;
    let discord = channel
        .as_any()
        .and_then(|adapter| adapter.downcast_ref::<DiscordChannel>())
        .ok_or_else(|| {
            (
                INVALID_PARAMS,
                format!("Channel '{instance_id}' is not a Discord instance"),
            )
        })?;
    let status = channel.status();
    if status != ChannelStatus::Connected {
        return Err((
            INTERNAL_ERROR,
            format!("Discord channel '{instance_id}' is not connected (status: {status:?})"),
        ));
    }
    discord.management_http().ok_or_else(|| {
        (
            INTERNAL_ERROR,
            format!("Discord channel '{instance_id}' has no active REST client"),
        )
    })
}

/// Extract a string field from params, returning an error response on failure.
fn param_str<'a>(params: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    params.get(key).and_then(|v| v.as_str())
}

/// Extract an ID from legacy numeric or exact decimal-string parameters.
fn param_u64(params: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    let value = params.get(key)?;
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

// ---------------------------------------------------------------------------
// 1. discord.validate_token
// ---------------------------------------------------------------------------

/// Validate a Discord bot token by calling the Discord API.
///
/// **Params:** `{ "token": "Bot-Token-Here" }`
///
/// Returns bot identity JSON on success.
pub async fn handle_validate_token(request: JsonRpcRequest) -> JsonRpcResponse {
    let params = match &request.params {
        Some(Value::Object(map)) => map,
        _ => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params object");
        }
    };

    let token = match param_str(params, "token") {
        Some(t) => t,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Missing required field: token",
            );
        }
    };

    // Basic format validation
    if token.len() < MIN_TOKEN_LENGTH {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "Token too short (got {} chars, minimum {})",
                token.len(),
                MIN_TOKEN_LENGTH,
            ),
        );
    }

    debug!("Validating Discord bot token (length={})", token.len());

    match api::validate_token(token).await {
        Ok(identity) => {
            let mut value = serde_json::to_value(&identity).unwrap_or(json!({}));
            value["bot_id_text"] = json!(identity.bot_id.to_string());
            JsonRpcResponse::success(request.id, value)
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Token validation failed: {e}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// 3. discord.list_guilds
// ---------------------------------------------------------------------------

/// List all guilds the Discord bot is a member of.
///
/// **Params:** `{ "channel_id": "discord" }` (optional, defaults to "discord")
pub async fn handle_list_guilds(
    request: JsonRpcRequest,
    registry: Arc<ChannelRegistry>,
) -> JsonRpcResponse {
    let params = request.params.as_ref().and_then(|v| v.as_object());

    let channel_id = params
        .and_then(|p| param_str(p, "channel_id"))
        .unwrap_or(DEFAULT_CHANNEL_ID);

    let http = match connected_discord_http(&registry, channel_id).await {
        Ok(http) => http,
        Err((code, message)) => return JsonRpcResponse::error(request.id, code, message),
    };
    debug!("Listing guilds for Discord channel '{}'", channel_id);
    match api::list_guilds(&http).await {
        Ok(guilds) => {
            let value: Vec<_> = guilds
                .iter()
                .map(|guild| {
                    let mut row = json!(guild);
                    row["guild_id_text"] = json!(guild.guild_id.to_string());
                    row
                })
                .collect();
            JsonRpcResponse::success(request.id, json!({ "guilds": value }))
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to list guilds: {e}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// 4. discord.list_channels
// ---------------------------------------------------------------------------

/// List all channels in a Discord guild.
///
/// **Params:** `{ "channel_id": "discord", "guild_id": 123456 }`
pub async fn handle_list_channels(
    request: JsonRpcRequest,
    registry: Arc<ChannelRegistry>,
) -> JsonRpcResponse {
    let params = match &request.params {
        Some(Value::Object(map)) => map,
        _ => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params object");
        }
    };

    let channel_id = param_str(params, "channel_id").unwrap_or(DEFAULT_CHANNEL_ID);

    let guild_id = match param_u64(params, "guild_id") {
        Some(id) => id,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Missing required field: guild_id",
            );
        }
    };

    let http = match connected_discord_http(&registry, channel_id).await {
        Ok(http) => http,
        Err((code, message)) => return JsonRpcResponse::error(request.id, code, message),
    };
    debug!(
        "Listing channels for guild {} via Discord channel '{}'",
        guild_id, channel_id,
    );
    match api::list_channels(&http, guild_id).await {
        Ok(channels) => {
            let value: Vec<_> = channels
                .iter()
                .map(|channel| {
                    let mut row = json!(channel);
                    row["channel_id_text"] = json!(channel.channel_id.to_string());
                    row
                })
                .collect();
            JsonRpcResponse::success(request.id, json!({ "channels": value }))
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to list channels: {e}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// 5. discord.audit_permissions
// ---------------------------------------------------------------------------

/// Audit the bot's permissions in a Discord guild.
///
/// **Params:** `{ "channel_id": "discord", "guild_id": 123456 }`
pub async fn handle_audit_permissions(
    request: JsonRpcRequest,
    registry: Arc<ChannelRegistry>,
) -> JsonRpcResponse {
    let params = match &request.params {
        Some(Value::Object(map)) => map,
        _ => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params object");
        }
    };

    let channel_id = param_str(params, "channel_id").unwrap_or(DEFAULT_CHANNEL_ID);

    let guild_id = match param_u64(params, "guild_id") {
        Some(id) => id,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Missing required field: guild_id",
            );
        }
    };

    let http = match connected_discord_http(&registry, channel_id).await {
        Ok(http) => http,
        Err((code, message)) => return JsonRpcResponse::error(request.id, code, message),
    };
    debug!(
        "Auditing permissions for guild {} via Discord channel '{}'",
        guild_id, channel_id,
    );
    match api::audit_guild_permissions(&http, guild_id).await {
        Ok(audit) => {
            let value = serde_json::to_value(&audit).unwrap_or(json!({}));
            JsonRpcResponse::success(request.id, value)
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to audit permissions: {e}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn discord_guild_ids_support_exact_decimal_strings_and_legacy_numbers() {
        let params = json!({ "exact": "1234567890123456789", "legacy": 1234567890123456789_u64, "invalid": "1.2" });
        let params = params.as_object().unwrap();
        assert_eq!(param_u64(params, "exact"), Some(1234567890123456789));
        assert_eq!(param_u64(params, "legacy"), Some(1234567890123456789));
        assert_eq!(param_u64(params, "invalid"), None);
    }

    fn make_request(method: &str, params: Value) -> JsonRpcRequest {
        JsonRpcRequest::with_id(method, Some(params), json!(1))
    }

    // -- validate_token -------------------------------------------------------

    #[tokio::test]
    async fn test_validate_token_missing_params() {
        let req = JsonRpcRequest::with_id("discord.validate_token", None, json!(1));
        let res = handle_validate_token(req).await;
        assert!(res.is_error());
        let err = res.error.unwrap();
        assert_eq!(err.code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn test_validate_token_missing_token_field() {
        let req = make_request("discord.validate_token", json!({}));
        let res = handle_validate_token(req).await;
        assert!(res.is_error());
        assert!(res.error.unwrap().message.contains("token"));
    }

    #[tokio::test]
    async fn test_validate_token_too_short() {
        let req = make_request("discord.validate_token", json!({ "token": "short" }));
        let res = handle_validate_token(req).await;
        assert!(res.is_error());
        assert!(res.error.unwrap().message.contains("too short"));
    }

    // -- list_guilds (without registry) ---------------------------------------

    #[tokio::test]
    async fn test_list_guilds_channel_not_found() {
        let registry = Arc::new(ChannelRegistry::new());
        let req = make_request(
            "discord.list_guilds",
            json!({ "channel_id": "nonexistent" }),
        );
        let res = handle_list_guilds(req, registry).await;
        assert!(res.is_error());
        assert!(res.error.unwrap().message.contains("not found"));
    }

    #[tokio::test]
    async fn discord_management_requires_the_selected_instances_running_client() {
        use crate::gateway::channel::Channel;
        use crate::gateway::interfaces::discord::DiscordConfig;

        let registry = ChannelRegistry::new();
        let config = DiscordConfig {
            bot_token: "test_token_that_is_long_enough_to_pass_validation_check".into(),
            ..Default::default()
        };
        let mut other = DiscordChannel::for_test("discord", config.clone());
        other.start().await.unwrap();
        registry.register(Box::new(other)).await;
        registry
            .register(Box::new(DiscordChannel::for_test("team.alpha", config)))
            .await;

        let error = connected_discord_http(&registry, "team.alpha")
            .await
            .err()
            .unwrap();
        assert!(error.1.contains("'team.alpha' is not connected"));
        let error = connected_discord_http(&registry, "discord")
            .await
            .err()
            .unwrap();
        assert!(error.1.contains("'discord' has no active REST client"));
    }

    // -- list_channels --------------------------------------------------------

    #[tokio::test]
    async fn test_list_channels_missing_guild_id() {
        let registry = Arc::new(ChannelRegistry::new());
        let req = make_request("discord.list_channels", json!({ "channel_id": "discord" }));
        let res = handle_list_channels(req, registry).await;
        assert!(res.is_error());
        assert!(res.error.unwrap().message.contains("guild_id"));
    }

    // -- audit_permissions ----------------------------------------------------

    #[tokio::test]
    async fn test_audit_permissions_missing_guild_id() {
        let registry = Arc::new(ChannelRegistry::new());
        let req = make_request(
            "discord.audit_permissions",
            json!({ "channel_id": "discord" }),
        );
        let res = handle_audit_permissions(req, registry).await;
        assert!(res.is_error());
        assert!(res.error.unwrap().message.contains("guild_id"));
    }
}
