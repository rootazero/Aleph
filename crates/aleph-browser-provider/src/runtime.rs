#[path = "../../../src/utils/no_window.rs"]
pub mod no_window;
#[path = "../../../src/utils/process_alive.rs"]
pub mod process_alive;
#[cfg(test)]
#[path = "../../../src/utils/source_scan.rs"]
pub mod source_scan;

pub mod paths {
    use std::path::PathBuf;

    pub fn get_config_dir() -> std::io::Result<PathBuf> {
        aleph_protocol::paths::aleph_home()
            .ok_or_else(|| std::io::Error::other("Aleph home could not be resolved"))
    }

    #[cfg(test)]
    include!("../../../src/utils/aleph_home_env_guard.rs");
}

#[path = "../../../src/security/content_sanitizer.rs"]
pub(crate) mod content_sanitizer;
#[path = "../../../src/security/secret_env.rs"]
pub(crate) mod secret_env;
#[path = "../../../src/security/safe_regex.rs"]
pub(crate) mod safe_regex;
#[path = "../../../src/security/unicode_guard.rs"]
pub(crate) mod unicode_guard;
pub mod security {
    pub use super::ssrf;
    pub(crate) use super::{content_sanitizer, safe_regex, secret_env, unicode_guard};
}

#[path = "ssrf.rs"]
pub mod ssrf;

#[path = "../../../src/config/types/privacy.rs"]
pub mod privacy;
pub mod config {
    pub use super::privacy as types;
}

#[path = "../../../src/pii/matches.rs"]
pub mod pii_matches;
#[path = "../../../src/pii/rules/mod.rs"]
pub mod pii_rules;
pub mod pii {
    pub use super::pii_matches as engine;
    pub use super::pii_matches::{PiiMatch, PiiSeverity};
    pub use super::pii_rules as rules;
    pub use rules::PiiRule;
}

#[path = "../../../src/runtimes/ledger.rs"]
pub mod ledger;
#[path = "../../../src/runtimes/installed_path.rs"]
mod installed_path;
pub mod runtimes {
    use std::path::PathBuf;

    pub use aleph_protocol::browser::OBSCURA_RUNTIME_WIRE as OBSCURA_RUNTIME;
    pub use super::ledger::{self, CapabilityLedger};
    include!("../../../src/runtimes/obscura_tag.rs");
    pub const OBSCURA_TAG: &str = obscura_tag!();

    pub fn get_runtimes_dir() -> std::io::Result<PathBuf> {
        Ok(super::paths::get_config_dir()?.join("runtimes"))
    }

    pub fn managed_cli_path() -> Option<PathBuf> {
        super::installed_path::installed_path("playwright-cli", get_runtimes_dir().ok().as_deref())
    }
}
