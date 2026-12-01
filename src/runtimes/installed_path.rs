use std::path::{Path, PathBuf};

use super::ledger::CapabilityLedger;

/// Resolve a system executable or a still-present entry in Aleph's runtime ledger.
pub fn installed_path(runtime: &str, runtimes_dir: Option<&Path>) -> Option<PathBuf> {
    which::which(runtime).ok().or_else(|| {
        CapabilityLedger::load_or_create(runtimes_dir?.join("ledger.json"))
            .executable(runtime)
            .map(Path::to_path_buf)
    })
}
