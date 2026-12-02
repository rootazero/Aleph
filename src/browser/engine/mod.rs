//! The two browser processes Aleph can drive, and the machinery both need.
//!
//! `Engine` is *what runs the page*; `BrowserDriver` (`super::profile`) is
//! *how Aleph talks to it*. They are orthogonal on purpose (spec §5.4): a
//! profile is an identity — its cookies, its data directory, its policy — and
//! the engine is the means, which the model may swap under a live profile.
//!
//! What lives here is only what BOTH engines need. Anything Chromium-shaped
//! (the `DevToolsActivePort` file, `--use-mock-keychain`) stays in
//! [`chromium`]; anything about a *record* of a launched process (the sidecar
//! registry, the orphan sweep) is in [`process`], because a sweep that had to
//! know which engine wrote a record before it could read it would need a
//! second derivation of that fact (判据 §12).

pub mod capability;
#[cfg(test)]
pub mod chromium;
#[cfg(test)]
pub mod obscura;
#[cfg(test)]
pub mod process;
#[cfg(test)]
#[path = "../../../crates/aleph-browser-provider/src/browser/engine/readiness.rs"]
pub mod readiness;
#[cfg(test)]
pub mod registry;

use std::path::{Path, PathBuf};
use super::error::BrowserError;
use super::profile::ObscuraRuntimeConfig;

pub use aleph_slot_api::browser::engine::Engine;
pub use capability::{
    capabilities, capabilities_json, describe_for_tool, supported_by, Cap, EngineCapabilities,
    CAP_FIELDS,
};
#[cfg(test)]
pub use obscura::ObscuraLauncher;

/// The obscura binary, resolved the same three ways every other runtime is.
///
/// Precedence, and the first arm is deliberately a hard failure: a pin that
/// does not exist is refused rather than fallen back from, because launching a
/// *different* binary than the one the operator named is worse than refusing
/// ([`ObscuraRuntimeConfig::pinned_binary`] states the same rule for the same
/// reason).
///
/// The other two arms mirror `probes::browser::managed_cli_path` exactly —
/// PATH first, then the capability ledger — so "where does a runtime binary
/// come from" has one answer in this codebase rather than two (判据 §16).
///
/// `pub(crate)` because the tool gate (`tools::probes::browser`) asks the same
/// question before it decides whether to offer the `browser_*` family, and it
/// asks it THROUGH this function for the reason `managed_cli_path`'s doc
/// already gives: two subsystems answering "is this driver's runtime present?"
/// with their own private lookup is precisely how that family spent four
/// rounds gated on `npx`. A sensor calling this never launches anything — the
/// resolution is a pin check, a `which`, and a ledger read.
pub(crate) fn resolve_obscura_binary(
    runtime: &ObscuraRuntimeConfig,
) -> Result<PathBuf, BrowserError> {
    if let Some(pinned) = runtime.pinned_binary() {
        let path = PathBuf::from(pinned);
        if path.is_file() {
            return Ok(path);
        }
        // `engine_unavailable` is the ONE constructor for this error and it
        // owns the remedy sentence; what this call site owns is the `tried`
        // half — "here is where I looked" — which is the only part that can
        // say the pin was the problem. `engine_unavailable_no_launcher` is
        // deliberately NOT used: it is Chromium-only and its remedy is about
        // `playwright-cli`, which has nothing to do with obscura.
        return Err(crate::browser::error::engine_unavailable(
            Engine::Obscura,
            format!(
                "[general.browser.obscura] binary_path points at {pinned}, which is not a \
                 file; a pin is refused rather than fallen back from, because launching some \
                 other obscura than the one you named would be worse than this error"
            ),
        ));
    }
    if let Ok(path) = which::which(crate::runtimes::OBSCURA_RUNTIME) {
        return Ok(path);
    }
    let dir = crate::runtimes::get_runtimes_dir().map_err(|e| {
        crate::browser::error::engine_unavailable(
            Engine::Obscura,
            format!("the runtimes directory could not be resolved: {e}"),
        )
    })?;
    crate::runtimes::CapabilityLedger::load_or_create(dir.join("ledger.json"))
        .executable(crate::runtimes::OBSCURA_RUNTIME)
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            crate::browser::error::engine_unavailable(
                Engine::Obscura,
                "not on PATH and not in the runtime ledger",
            )
        })
}

#[cfg(test)]
mod native;

#[cfg(test)]
pub use native::*;
