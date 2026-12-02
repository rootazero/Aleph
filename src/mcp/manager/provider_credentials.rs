//! Core-side translation of saved MCP definitions into one connection's credentials.

use std::collections::HashMap;

use aleph_mcp_provider_ipc::{
    types::TransportPreference, AccessHeaders, ConnectionKey, ConnectionSpec, ConnectionTransport,
    Diagnosis, WireFailure,
};

use super::{secret_resolver::resolve_secret_map, McpManagerConfig, McpTransportType};
use crate::secrets::AsyncSecretResolver;

pub(super) struct OAuthGrant {
    server_id: String,
    url: String,
    headers: HashMap<String, String>,
}

impl OAuthGrant {
    pub(super) async fn refresh(&self) -> Result<AccessHeaders, WireFailure> {
        let token = crate::mcp::auth::refresh_bearer_token(&self.server_id, &self.url)
            .await
            .ok_or(WireFailure::Definitive {
                diagnosis: Diagnosis::AuthExpired,
            })?;
        Ok(with_bearer(self.headers.clone(), token).into())
    }
}

/// Resolve credentials at admission time. The provider receives only the
/// environment or access headers belonging to this exact binding.
pub(super) async fn connection_spec(
    key: ConnectionKey,
    config: McpManagerConfig,
    resolver: Option<&dyn AsyncSecretResolver>,
    sampling_enabled: bool,
) -> Result<(ConnectionSpec, Option<OAuthGrant>), String> {
    config.validate()?;
    let (transport, oauth) = match config.transport {
        McpTransportType::Stdio => (
            ConnectionTransport::Stdio {
                command: config.command.ok_or("MCP stdio command is missing")?,
                args: config.args,
                env: resolve_secret_map(&config.env, resolver).await,
                cwd: config.cwd,
                requires_runtime: config.requires_runtime,
            },
            None,
        ),
        McpTransportType::Http | McpTransportType::Sse => {
            let url = config.url.ok_or("MCP remote URL is missing")?;
            let mut headers = resolve_secret_map(&config.headers, resolver).await;
            let oauth = if config
                .headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("authorization"))
            {
                None
            } else {
                let grant = OAuthGrant {
                    server_id: key.server_id.clone(),
                    url: url.clone(),
                    headers: headers.clone(),
                };
                if let Some(token) =
                    crate::mcp::auth::stored_bearer_token(&key.server_id, &url).await
                {
                    headers = with_bearer(headers, token);
                }
                Some(grant)
            };
            let preference = if config.transport == McpTransportType::Http {
                TransportPreference::Http
            } else {
                TransportPreference::Sse
            };
            (
                ConnectionTransport::Remote {
                    url,
                    headers: headers.into(),
                    preference,
                },
                oauth,
            )
        }
    };
    Ok((
        ConnectionSpec {
            key,
            transport,
            timeout_seconds: config.timeout_seconds,
            sampling_enabled,
        },
        oauth,
    ))
}

fn with_bearer(mut headers: HashMap<String, String>, token: String) -> HashMap<String, String> {
    headers.insert("Authorization".into(), format!("Bearer {token}"));
    headers
}
