use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const PROXY_ROUTE_SPEC_ENV: &str = "ALEPH_SANDBOX_PROXY_ROUTE_SPEC";

/// Contract between the host (`aleph-server`) and the netns (`sandbox-init`).
///
/// - `uds_path`: the Unix-domain socket the host bridge listens on; the bwrap
///   driver bind-mounts its parent directory into the sandbox at the same
///   path, and the netns-side local bridge connects to it.
/// - `env_keys`: the proxy env vars (`HTTP_PROXY`, …) whose loopback **port**
///   `sandbox-init` rewrites to the local bridge's port (scheme + structure
///   preserved). Their pre-rewrite value points at the host proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyRouteSpec {
    pub uds_path: PathBuf,
    pub env_keys: Vec<String>,
}

impl ProxyRouteSpec {
    /// Serialize for transport via [`PROXY_ROUTE_SPEC_ENV`].
    pub fn to_env_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Parse from the [`PROXY_ROUTE_SPEC_ENV`] value.
    pub fn from_env_json(value: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(value)
    }
}
