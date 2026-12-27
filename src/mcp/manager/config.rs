//! MCP Manager Configuration Persistence
//!
//! This module provides persistent storage for MCP server configurations.
//! Configurations are stored in JSON format and support environment variable expansion.
//!
//! # Features
//!
//! - JSON serialization for human-readable config files
//! - Environment variable expansion with `${VAR}` syntax
//! - Auto-start filtering for startup initialization
//! - Atomic save with parent directory creation
//!
//! # Example
//!
//! ```ignore
//! use alephcore::mcp::manager::McpPersistentConfig;
//! use std::path::Path;
//!
//! // Load configuration
//! let mut config = McpPersistentConfig::load(McpPersistentConfig::default_path().as_path()).await?;
//!
//! // Add a server
//! config.upsert_server(McpManagerConfig::stdio("my-server", "My Server", "npx"));
//!
//! // Expand environment variables before use
//! config.expand_env_vars();
//!
//! // Save configuration
//! config.save(McpPersistentConfig::default_path().as_path()).await?;
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::types::McpManagerConfig;
use crate::error::{AlephError, Result};

/// Persistent configuration for MCP Manager
///
/// This struct holds all MCP server configurations and provides methods for
/// loading, saving, and manipulating the configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPersistentConfig {
    /// Configuration version for future migrations
    #[serde(default = "default_version")]
    pub version: u32,

    /// Map of server ID to server configuration
    #[serde(default)]
    pub servers: HashMap<String, McpManagerConfig>,

    /// Only an explicit write creates continuity evidence. Legacy rows stay usable manually.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub definition_instances: HashMap<String, uuid::Uuid>,
}

const fn default_version() -> u32 {
    1
}

impl Default for McpPersistentConfig {
    fn default() -> Self {
        Self {
            version: 1,
            servers: HashMap::new(),
            definition_instances: HashMap::new(),
        }
    }
}

impl McpPersistentConfig {
    /// Get the default configuration file path
    ///
    /// Returns `<config_dir>/mcp_config.json` — the same `ALEPH_HOME`-aware
    /// resolution every other piece of Aleph state uses, so the file the MCP
    /// manager loads is the file self-management writes.
    #[must_use]
    pub fn default_path() -> PathBuf {
        crate::utils::paths::get_config_dir()
            .unwrap_or_else(|_| PathBuf::from(".aleph"))
            .join("mcp_config.json")
    }

    /// Load configuration from a file
    ///
    /// If the file does not exist, returns a default empty configuration.
    /// If the file exists but cannot be parsed, returns an error.
    pub async fn load(path: &Path) -> Result<Self> {
        match tokio::fs::read_to_string(path).await {
            Ok(contents) => serde_json::from_str(&contents).map_err(|e| AlephError::ConfigError {
                message: format!("Failed to parse MCP config at {}: {}", path.display(), e),
                suggestion: Some(
                    "Check the JSON syntax in your MCP configuration file".to_string(),
                ),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::debug!("MCP config not found at {}, using default", path.display());
                Ok(Self::default())
            }
            Err(e) => Err(AlephError::IoError(format!(
                "Failed to read MCP config at {}: {}",
                path.display(),
                e
            ))),
        }
    }

    /// Save configuration to a file
    ///
    /// Creates parent directories if they don't exist.
    /// Writes pretty-printed JSON for human readability.
    pub async fn save(&self, path: &Path) -> Result<()> {
        // Create parent directories if needed
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                AlephError::IoError(format!(
                    "Failed to create config directory {}: {}",
                    parent.display(),
                    e
                ))
            })?;
        }

        // Serialize to pretty JSON
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| AlephError::IoError(format!("Failed to serialize MCP config: {e}")))?;

        // Write atomically by writing to temp file and renaming
        let temp_path = path.with_extension("json.tmp");
        tokio::fs::write(&temp_path, &json).await.map_err(|e| {
            AlephError::IoError(format!(
                "Failed to write MCP config to {}: {}",
                temp_path.display(),
                e
            ))
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            if let Err(e) = tokio::fs::set_permissions(&temp_path, perms).await {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(AlephError::IoError(format!(
                    "Failed to restrict MCP config permissions at {}: {}",
                    temp_path.display(),
                    e
                )));
            }
        }

        // fsync the temp file before rename so a power loss between the
        // write and the rename does not leave the temp file half-written
        // and the next `load` reading the old (pre-rename) file.
        #[cfg(unix)]
        {
            if let Ok(file) = tokio::fs::File::open(&temp_path).await {
                let _ = file.sync_all().await;
            }
        }

        if let Err(e) = tokio::fs::rename(&temp_path, path).await {
            // Clean up orphaned temp file on rename failure
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(AlephError::IoError(format!(
                "Failed to rename temp config to {}: {}",
                path.display(),
                e
            )));
        }

        // fsync the parent directory so the rename itself is durable across
        // power loss. Without this, the kernel may reorder the directory
        // entry update after the temp file's data blocks, and a crash in
        // between can leave a half-applied rename visible to the next boot.
        // Same defensive pattern as auth/storage.rs::save_to_file.
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            if let Ok(dir) = tokio::fs::File::open(parent).await {
                if let Err(e) = dir.sync_all().await {
                    tracing::warn!(
                        parent = %parent.display(),
                        error = %e,
                        "MCP config parent dir fsync failed (best-effort)"
                    );
                }
            }
        }

        tracing::debug!("Saved MCP config to {}", path.display());
        Ok(())
    }

    /// Add or update a server configuration
    ///
    /// If a server with the same ID exists, it will be replaced.
    pub fn upsert_server(&mut self, config: McpManagerConfig) {
        self.definition_instances
            .insert(config.id.clone(), uuid::Uuid::new_v4());
        self.servers.insert(config.id.clone(), config);
    }

    /// Remove a server configuration by ID
    ///
    /// Returns the removed configuration if it existed.
    pub fn remove_server(&mut self, id: &str) -> Option<McpManagerConfig> {
        self.definition_instances.remove(id);
        self.servers.remove(id)
    }

    /// Get a server configuration by ID
    #[must_use]
    pub fn get_server(&self, id: &str) -> Option<&McpManagerConfig> {
        self.servers.get(id)
    }

    /// Get all servers that should auto-start
    ///
    /// Returns references to all configurations where `auto_start` is true.
    #[must_use]
    pub fn auto_start_servers(&self) -> Vec<&McpManagerConfig> {
        self.servers
            .values()
            .filter(|config| config.auto_start)
            .collect()
    }

    /// Expand environment variables in all server configurations
    ///
    /// Expands `${VAR}` patterns in:
    /// - Environment variable values
    /// - Command path
    /// - Command arguments
    /// - URL
    pub fn expand_env_vars(&mut self) {
        for config in self.servers.values_mut() {
            // Expand in env values in place to avoid cloning keys/values that do
            // not contain `${VAR}` patterns.
            for value in config.env.values_mut() {
                if let Some(expanded) = expand_env_var(value) {
                    *value = expanded;
                }
            }

            // Expand in command
            if let Some(cmd) = &mut config.command {
                if let Some(expanded) = expand_env_var(cmd) {
                    *cmd = expanded;
                }
            }

            // Expand in args in place to avoid cloning arguments that do not
            // contain `${VAR}` patterns.
            for arg in &mut config.args {
                if let Some(expanded) = expand_env_var(arg) {
                    *arg = expanded;
                }
            }

            // Expand in URL
            if let Some(url) = &mut config.url {
                if let Some(expanded) = expand_env_var(url) {
                    *url = expanded;
                }
            }
        }
    }
}

/// Expand environment variables in a string
///
/// Supports `${VAR}` syntax. Returns `None` if no variables were found,
/// or `Some(expanded)` if at least one variable was expanded.
///
/// Unknown variables are left as-is.
fn expand_env_var(s: &str) -> Option<String> {
    if !s.contains("${") {
        return None;
    }

    // Static regex compiled once, reused on every call
    static ENV_VAR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = ENV_VAR_RE.get_or_init(|| match Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}") {
        Ok(re) => re,
        Err(e) => panic!("hardcoded regex is valid: {e}"),
    });

    let mut result = s.to_string();
    let mut found = false;

    for caps in re.captures_iter(s) {
        let (full_match, var_name) = match (caps.get(0), caps.get(1)) {
            (Some(m), Some(v)) => (m.as_str(), v.as_str()),
            _ => continue,
        };

        if let Ok(value) = std::env::var(var_name) {
            result = result.replace(full_match, &value);
            found = true;
        }
        // If env var not found, leave the ${VAR} as-is
    }

    if found {
        Some(result)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_default_path() {
        // `default_path` resolves off `ALEPH_HOME` via `get_config_dir`, and
        // every writer of that variable holds `ALEPH_HOME_TEST_GUARD` — this
        // reader must hold it too, or a concurrently-running handler test's
        // tempdir override is observed mid-window and the `.aleph` assertion
        // fails on a path that points at somebody else's scratch dir.
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = McpPersistentConfig::default_path();
        assert!(path.ends_with("mcp_config.json"));
        // The file lives in the CONFIG DIR, which is `~/.aleph` by default
        // but `$ALEPH_HOME` when the operator (or a test) relocated the
        // state directory. Asserting the literal ".aleph" would pin the
        // default location only and would fail for any legitimately
        // relocated home, so the contract is asserted against the resolved
        // config dir instead.
        let expected_parent = crate::utils::paths::get_config_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from(".aleph"));
        assert_eq!(path.parent(), Some(expected_parent.as_path()));
    }

    #[test]
    fn test_expand_env_var_basic() {
        std::env::set_var("TEST_MCP_VAR", "expanded_value");

        let result = expand_env_var("prefix_${TEST_MCP_VAR}_suffix");
        assert_eq!(result, Some("prefix_expanded_value_suffix".to_string()));

        std::env::remove_var("TEST_MCP_VAR");
    }

    #[test]
    fn test_expand_env_var_multiple() {
        std::env::set_var("TEST_VAR1", "one");
        std::env::set_var("TEST_VAR2", "two");

        let result = expand_env_var("${TEST_VAR1}/${TEST_VAR2}");
        assert_eq!(result, Some("one/two".to_string()));

        std::env::remove_var("TEST_VAR1");
        std::env::remove_var("TEST_VAR2");
    }

    #[test]
    fn test_expand_env_var_no_match() {
        let result = expand_env_var("no variables here");
        assert_eq!(result, None);
    }

    #[test]
    fn test_expand_env_var_unknown() {
        // Unknown variables are left as-is
        let result = expand_env_var("${UNKNOWN_VAR_12345}");
        assert_eq!(result, None); // No expansion happened, returns None
    }

    #[test]
    fn test_expand_env_var_partial() {
        std::env::set_var("TEST_KNOWN", "known");

        // One known, one unknown
        let result = expand_env_var("${TEST_KNOWN}/${UNKNOWN_VAR_12345}");
        assert_eq!(result, Some("known/${UNKNOWN_VAR_12345}".to_string()));

        std::env::remove_var("TEST_KNOWN");
    }

    #[tokio::test]
    async fn test_load_nonexistent() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("nonexistent.json");

        let config = McpPersistentConfig::load(&config_path).await.unwrap();
        assert_eq!(config.version, 1);
        assert!(config.servers.is_empty());
    }

    #[tokio::test]
    async fn test_save_and_load() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("mcp_config.json");

        // Create config with a server
        let mut config = McpPersistentConfig::default();
        config.upsert_server(McpManagerConfig::stdio(
            "test-server",
            "Test Server",
            "/usr/bin/test",
        ));

        // Save
        config.save(&config_path).await.unwrap();

        // Load
        let loaded = McpPersistentConfig::load(&config_path).await.unwrap();
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.servers.len(), 1);
        assert!(loaded.servers.contains_key("test-server"));

        let server = loaded.get_server("test-server").unwrap();
        assert_eq!(server.name, "Test Server");
        assert_eq!(server.command, Some("/usr/bin/test".to_string()));
    }

    #[tokio::test]
    async fn test_save_creates_parent_dirs() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir
            .path()
            .join("nested")
            .join("dir")
            .join("config.json");

        let config = McpPersistentConfig::default();
        config.save(&config_path).await.unwrap();

        assert!(config_path.exists());
    }

    #[test]
    fn test_upsert_server() {
        let mut config = McpPersistentConfig::default();

        // Add first server
        config.upsert_server(McpManagerConfig::stdio("server1", "Server 1", "/bin/cmd1"));
        assert_eq!(config.servers.len(), 1);

        // Add second server
        config.upsert_server(McpManagerConfig::stdio("server2", "Server 2", "/bin/cmd2"));
        assert_eq!(config.servers.len(), 2);

        // Update first server
        config.upsert_server(McpManagerConfig::stdio(
            "server1",
            "Updated Server 1",
            "/bin/cmd1-updated",
        ));
        assert_eq!(config.servers.len(), 2);
        assert_eq!(
            config.get_server("server1").unwrap().name,
            "Updated Server 1"
        );
    }

    #[test]
    fn test_remove_server() {
        let mut config = McpPersistentConfig::default();
        config.upsert_server(McpManagerConfig::stdio("server1", "Server 1", "/bin/cmd1"));
        config.upsert_server(McpManagerConfig::stdio("server2", "Server 2", "/bin/cmd2"));

        // Remove existing
        let removed = config.remove_server("server1");
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().id, "server1");
        assert_eq!(config.servers.len(), 1);

        // Remove non-existing
        let removed = config.remove_server("nonexistent");
        assert!(removed.is_none());
        assert_eq!(config.servers.len(), 1);
    }

    #[test]
    fn test_get_server() {
        let mut config = McpPersistentConfig::default();
        config.upsert_server(McpManagerConfig::stdio("server1", "Server 1", "/bin/cmd1"));

        assert!(config.get_server("server1").is_some());
        assert!(config.get_server("nonexistent").is_none());
    }

    #[test]
    fn test_auto_start_servers() {
        let mut config = McpPersistentConfig::default();

        // Add server with auto_start = true (default)
        config.upsert_server(McpManagerConfig::stdio("auto1", "Auto 1", "/bin/cmd1"));

        // Add server with auto_start = false
        config.upsert_server(
            McpManagerConfig::stdio("manual1", "Manual 1", "/bin/cmd2").with_auto_start(false),
        );

        // Add another auto-start server
        config.upsert_server(McpManagerConfig::stdio("auto2", "Auto 2", "/bin/cmd3"));

        let auto_servers = config.auto_start_servers();
        assert_eq!(auto_servers.len(), 2);

        let auto_ids: Vec<&str> = auto_servers.iter().map(|s| s.id.as_str()).collect();
        assert!(auto_ids.contains(&"auto1"));
        assert!(auto_ids.contains(&"auto2"));
        assert!(!auto_ids.contains(&"manual1"));
    }

    #[test]
    fn test_expand_env_vars_config() {
        std::env::set_var("TEST_API_KEY", "secret123");
        std::env::set_var("TEST_HOME", "/home/user");

        let mut config = McpPersistentConfig::default();

        let mut server = McpManagerConfig::stdio("test", "Test", "${TEST_HOME}/bin/server");
        server.args = vec![
            "--config".to_string(),
            "${TEST_HOME}/config.json".to_string(),
        ];
        server
            .env
            .insert("API_KEY".to_string(), "${TEST_API_KEY}".to_string());

        config.upsert_server(server);
        config.expand_env_vars();

        let server = config.get_server("test").unwrap();
        assert_eq!(server.command, Some("/home/user/bin/server".to_string()));
        assert_eq!(server.args[1], "/home/user/config.json");
        assert_eq!(server.env.get("API_KEY").unwrap(), "secret123");

        std::env::remove_var("TEST_API_KEY");
        std::env::remove_var("TEST_HOME");
    }

    #[tokio::test]
    async fn test_load_invalid_json() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("invalid.json");

        tokio::fs::write(&config_path, "{ invalid json }")
            .await
            .unwrap();

        let result = McpPersistentConfig::load(&config_path).await;
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            AlephError::ConfigError { .. }
        ));
    }

    #[test]
    fn test_serde_roundtrip() {
        let mut config = McpPersistentConfig::default();
        config.upsert_server(
            McpManagerConfig::stdio("test", "Test Server", "/usr/bin/test")
                .with_args(vec!["--verbose".to_string()])
                .with_runtime("node")
                .with_timeout(60),
        );

        let json = serde_json::to_string_pretty(&config).unwrap();
        let deserialized: McpPersistentConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.version, config.version);
        assert_eq!(deserialized.servers.len(), config.servers.len());

        let server = deserialized.get_server("test").unwrap();
        assert_eq!(server.name, "Test Server");
        assert_eq!(server.requires_runtime, Some("node".to_string()));
        assert_eq!(server.timeout_seconds, Some(60));
    }
}
