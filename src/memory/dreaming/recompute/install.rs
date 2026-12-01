use std::path::PathBuf;
use std::sync::Arc;

use super::process::ProviderError;
use crate::gateway::pty::provider_install::{resolve_graph_provider, InstalledTerminalProvider};

pub(super) async fn resolve(
    revision: String,
    server: Option<PathBuf>,
) -> Result<Arc<InstalledTerminalProvider>, ProviderError> {
    tokio::task::spawn_blocking(move || {
        let server = match server {
            Some(path) => path,
            None => std::env::current_exe()?,
        };
        let selected = (revision != "bundled").then_some(revision.as_str());
        resolve_graph_provider(&server, selected)
            .map(Arc::new)
            .map_err(|error| ProviderError::Artifact(error.to_string()))
    })
    .await
    .map_err(|error| ProviderError::Artifact(error.to_string()))?
}
