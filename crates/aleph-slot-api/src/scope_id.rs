//! Canonical syntax for scoped persistent identities.

pub const GLOBAL_NS: &str = "global";
pub const NS_SEP: &str = "__";
pub const SCOPED_FAMILIES: [&str; 3] = ["proj-", "u-", "p-"];
pub const OWNER_USER_ID: &str = "u-owner";

/// Compose the storage partition key for a memory write/read given the base
/// `agent_id` and a project namespace.
///
/// Global namespace → the base id unchanged (non-breaking). Otherwise the
/// project is appended with `NS_SEP` so the existing `(agent_id, …)` partition
/// — DB rows and the `note/{agent_id}/…` directory alike — isolates the project
/// automatically with no schema change.
#[must_use]
pub fn scoped_agent_id(base: &str, ns: &str) -> String {
    if ns == GLOBAL_NS {
        base.to_string()
    } else {
        format!("{base}{NS_SEP}{ns}")
    }
}

/// `true` when `agent_id` already carries a scope suffix from one of
/// `SCOPED_FAMILIES`, i.e. it is the OUTPUT of a composition rather than a
/// base agent id.
///
/// Reject this value at an unscoped input boundary before composing an ID,
/// since composition is not idempotent.
///
/// Derived from `SCOPED_FAMILIES`, never from a second literal list: a new
/// family added there is recognised here for free.
#[must_use]
pub fn is_composed_id(agent_id: &str) -> bool {
    agent_id
        .split_once(NS_SEP)
        .is_some_and(|(_, suffix)| SCOPED_FAMILIES.iter().any(|f| suffix.starts_with(f)))
}
