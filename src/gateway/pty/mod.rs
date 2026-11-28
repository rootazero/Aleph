//! Core metadata and process isolation for the registered terminal capability.

pub mod jail;
pub(crate) mod manager;
pub(crate) mod provider;
pub(crate) mod provider_install;
mod types;
pub use types::{owner_admits, SessionOwner, TerminalResidual};

/// The workspace roots a PTY may be spawned under, read fresh on every
/// spawn — a boot-time snapshot would let a workspace registered after
/// start-up stay unusable until restart.
///
/// The root is `workspace_root_for(&defaults)`, NOT `default_workspace_root()`:
/// the latter answers "where does this live when nothing is configured",
/// which is a different question and is wrong on every install that sets
/// `[agents.defaults] workspace_root`.
///
/// The directory is created if missing. `agent_resolver::resolve_one`
/// already provisions `<root>/<agent_id>` via `create_dir_all` for every
/// configured agent, which creates this same root as a side effect the
/// first time any agent is resolved — this makes that guarantee explicit
/// here too, so a fresh install's default-cwd `pty.spawn` does not depend on
/// some other subsystem having run first. A failed create is not fatal: it
/// just leaves the root unresolvable, which [`jail::resolve_spawn_cwd`]
/// already treats as "not registered" and refuses — never as "allow
/// anywhere".
#[must_use]
pub fn workspace_roots(defaults: &crate::config::types::AgentDefaults) -> Vec<std::path::PathBuf> {
    let root = crate::config::agent_resolver::workspace_root_for(defaults);
    let _ = std::fs::create_dir_all(&root);
    vec![root]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `workspace_roots` must resolve the root the rest of the daemon
    /// actually uses, which means honouring a configured
    /// `[agents.defaults] workspace_root` rather than answering with the
    /// built-in default.
    ///
    /// Written because the two are a documented trap in this repo and this
    /// function had no test of its own: `default_workspace_root()` answers
    /// "where does this live when nothing is configured", while
    /// `workspace_root_for(defaults)` answers "where does it live". Reaching
    /// for the first is silent on an unconfigured machine — including every
    /// developer's and CI's — and wrong on exactly the installs that set the
    /// key. The signatures are the tell: one takes no argument, so it cannot
    /// be reading configuration at all.
    ///
    /// The assertion is also the reason this test needs no environment
    /// isolation, which is the second half of why it is worth having: with
    /// `workspace_root` set, `workspace_root_for` returns it without
    /// consulting `ALEPH_HOME` at all (`agent_resolver/mod.rs:487`). Every
    /// path here is one the test owns.
    #[test]
    fn workspace_roots_honours_a_configured_root_rather_than_the_default() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let configured = tmp.path().join("chosen");

        let defaults = crate::config::types::AgentDefaults {
            workspace_root: Some(configured.clone()),
            ..Default::default()
        };

        let roots = workspace_roots(&defaults);

        assert_eq!(
            roots.len(),
            1,
            "one root, so `canonical_roots[0]` is deterministic"
        );
        assert_eq!(
            roots[0], configured,
            "a configured workspace_root must win over default_workspace_root()"
        );
        assert!(
            configured.is_dir(),
            "the root must exist afterwards -- the jail refuses a root it cannot canonicalise, \
             so a resolver that only computes the path hands the jail an empty allowed set"
        );
    }
}
