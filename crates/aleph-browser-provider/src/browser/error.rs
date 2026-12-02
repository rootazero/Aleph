//! Native constructors for the canonical [`BrowserError`].
//!
//! P0 Task 8 A4 moved the canonical `BrowserError` enum (27 variants),
//! `StaleReason` + `Display`, and the private `tab_gone_text` /
//! `unsupported_text` formatters to `aleph_slot_api::browser::error`. This
//! module now keeps only the two native constructors — `engine_unavailable`
//! and `engine_unavailable_no_launcher` — because both consult the Core
//! `chromium_resolve` module's `CHROMIUM_INSTALL_ARGS` and
//! `PLAYWRIGHT_CLI_MISSING_REMEDY` constants and stay in the layer that owns
//! those facts. They reach the canonical error type through the re-export
//! below; no native error remapping or fallback.
//!
//! `BrowserError` / `StaleReason` are re-exported so every existing
//! `use crate::browser::error::BrowserError` / `StaleReason` keeps resolving,
//! the test module keeps compiling, and the constructor bodies' `.to_string()`
//! assertions keep matching the same sentences. The test module is
//! unmodified: it is a consumer of the re-export, not a second author of the
//! error vocabulary.

use std::fmt;

use super::engine::Engine;
pub use aleph_slot_api::browser::error::{BrowserError, StaleReason};

/// The ONLY constructor for [`BrowserError::EngineUnavailable`].
///
/// The Chromium command text is `format!`-built from `CHROMIUM_INSTALL_ARGS`
/// (`browser::chromium_resolve`), not typed out a second time: a literal here
/// compared against a literal in the test only proves the two agree with each
/// other, never that either still names a command that exists. Sourced from
/// `chromium_resolve`, not `builtin_tools::runtime_manage`, because
/// `chromium_resolve` owns the install route, so it owns the fact. (Not an
/// acyclicity argument any more: after this task `chromium_resolve` also calls
/// `error::engine_unavailable`, so the two modules reference each other —
/// legal in Rust, and the point here is which module authors the command, not
/// the shape of the graph.)
pub fn engine_unavailable(engine: Engine, tried: impl fmt::Display) -> BrowserError {
    let install_hint = match engine {
        Engine::Chromium => {
            let args = crate::browser::chromium_resolve::CHROMIUM_INSTALL_ARGS.join(" ");
            format!(
                "No chromium for the browser ({tried}). Run `playwright-cli {args}` yourself \
                 — a plain local command, not an operator-gated tool. Operators can instead \
                 run `runtime_manage{{action:\"install\", capability:\"chromium\"}}` or pin \
                 one with [general.browser.runtime] binary_path."
            )
        }
        Engine::Obscura => format!(
            "No obscura for the browser ({tried}). It is installed only from Aleph's \
             runtime ledger. Operators can run \
             `runtime_manage{{action:\"install\", capability:\"obscura\"}}` or pin a binary \
             with [general.browser.obscura] binary_path. To keep working right now, start \
             the other engine from cold: `browser_open{{engine:\"chromium\"}}` — \
             `switch_engine` cannot help, because obscura never came up and there is no \
             live browser to migrate."
        ),
    };
    BrowserError::EngineUnavailable {
        engine,
        tried: tried.to_string(),
        install_hint,
    }
}

/// [`BrowserError::EngineUnavailable`] for the ONE cause [`engine_unavailable`]
/// cannot name correctly (fix round 1, F1): `playwright-cli` itself is not on
/// PATH or in the runtime ledger. `engine_unavailable`'s ordinary Chromium
/// hint says "Run `playwright-cli install-browser chromium` yourself" —
/// correct when the CLI exists and only the browser is missing, a dead end
/// when the CLI is the thing that is missing. `engine_unavailable` cannot
/// tell the two causes apart from a `Display`; only the caller that tried to
/// locate the CLI knows which one happened. **That caller is
/// `super::chromium_resolve::resolve_binary`'s third route**, which is where
/// the lookup lives and which therefore owns this subject; it was
/// `chromium.rs`'s eager call until W5 moved it, and this sentence named the
/// old site for as long as it took someone to read it.
///
/// Chromium only: there is no obscura equivalent — obscura's hint never
/// mentions `playwright-cli`, so this cause cannot occur for it.
///
/// The install hint keeps exactly one author per cause: this function is the
/// only place that builds THIS hint, same as [`engine_unavailable`] is the
/// only place that builds the ordinary one, and both defer the actual remedy
/// sentence to `super::chromium_resolve::PLAYWRIGHT_CLI_MISSING_REMEDY`
/// rather than typing it out here a second time.
pub fn engine_unavailable_no_launcher(tried: impl fmt::Display) -> BrowserError {
    let install_hint = format!(
        "No chromium for the browser ({tried}). {}",
        crate::browser::chromium_resolve::PLAYWRIGHT_CLI_MISSING_REMEDY
    );
    BrowserError::EngineUnavailable {
        engine: Engine::Chromium,
        tried: tried.to_string(),
        install_hint,
    }
}
