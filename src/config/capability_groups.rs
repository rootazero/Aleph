//! Typed intent for operator-managed capability groups.
//!
//! A group is an addressable unit that owns the *desired* state of a set of
//! capability members. This module holds only the persisted intent — the
//! membership, the group's own enabled flag, and the derived "is this member
//! effectively on?" answer. Lifecycle, admission and cleanup stay with the
//! member's own source; a group never owns a member's runtime.
//!
//! The effective rule for a grouped member is
//! `native_enabled && group_enabled`; an ungrouped member keeps following its
//! native flag alone. Both live in the same [`Config`] snapshot, so a
//! candidate that changes either one is validated and committed together.
//!
//! See `docs/superpowers/specs/2026-12-02-capability-group-design.md`.

use crate::config::types::policies::TerminalConfig;
use crate::config::Config;
use crate::error::{AlephError, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

// =============================================================================
// GroupId
// =============================================================================

/// Longest accepted group ID, in bytes.
pub const MAX_GROUP_ID_LEN: usize = 64;

/// A stable, operator-visible identifier for a group.
///
/// The ID is the group's address everywhere it is published (config file
/// section, tool resource ID, event frame), so it has to be stable and has to
/// survive a rename of anything *inside* the group. It is therefore validated
/// at the boundary: lowercase ASCII slug, at most [`MAX_GROUP_ID_LEN`] bytes,
/// starting with an alphanumeric character.
///
/// The shape is checked while deserializing, so an invalid ID is a parse
/// failure rather than a value that only fails later, in some unrelated
/// commit path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct GroupId(String);

impl GroupId {
    /// Build a validated group ID.
    ///
    /// # Errors
    /// Returns [`AlephError::InvalidConfig`] when the raw ID does not match
    /// the slug rules.
    pub fn new(raw: &str) -> Result<Self> {
        if !Self::is_valid(raw) {
            return Err(AlephError::invalid_config(format!(
                "invalid capability group id '{raw}': expected a lowercase slug of 1..={MAX_GROUP_ID_LEN} \
                 bytes starting with a letter or digit and containing only letters, digits, '-' or '_'"
            )));
        }
        Ok(Self(raw.to_owned()))
    }

    /// Whether `raw` is a well-formed group ID.
    #[must_use]
    pub fn is_valid(raw: &str) -> bool {
        if raw.is_empty() || raw.len() > MAX_GROUP_ID_LEN {
            return false;
        }
        let mut chars = raw.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
            return false;
        }
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }

    /// The ID as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for GroupId {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        GroupId::new(&raw).map_err(serde::de::Error::custom)
    }
}

// =============================================================================
// GroupMember
// =============================================================================

/// A capability that can belong to a group.
///
/// Only members whose source can report its own lifecycle are listed here:
/// the group orchestrator composes members, it does not implement them.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GroupMember {
    /// The embedded terminal (`pty.*`) provider.
    Terminal,
    /// The memory provider (derived runtime over raw session storage).
    Memory,
}

impl GroupMember {
    /// The stable lowercase name used in config files and event frames.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Memory => "memory",
        }
    }
}

impl fmt::Display for GroupMember {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// =============================================================================
// GroupDefinition
// =============================================================================

/// The persisted intent of one group.
///
/// `enabled` is the group's own switch; it defaults to **false**, so a group
/// that is written down without an explicit `enabled = true` is off. `members`
/// is a set: the same member cannot be listed twice inside one group, and
/// validation refuses the same member appearing in two groups at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupDefinition {
    /// Whether the group is enabled. Default `false`.
    #[serde(default)]
    pub enabled: bool,
    /// The members this group owns.
    #[serde(default)]
    pub members: BTreeSet<GroupMember>,
}

// =============================================================================
// Validation
// =============================================================================

/// Validate the whole group map.
///
/// Refuses, before any disk or lifecycle effect:
/// - a malformed group ID (defensive: the ID is also checked at parse time),
/// - the same member assigned to two different groups.
///
/// An empty group is valid: it reports its intended enabled state with zero
/// members.
pub fn validate_groups(groups: &BTreeMap<GroupId, GroupDefinition>) -> Result<()> {
    // member -> the group that claims it
    let mut owners: BTreeMap<GroupMember, &GroupId> = BTreeMap::new();

    for (id, definition) in groups {
        if !GroupId::is_valid(id.as_str()) {
            return Err(AlephError::invalid_config(format!(
                "invalid capability group id '{id}'"
            )));
        }
        for member in &definition.members {
            if let Some(previous) = owners.get(member) {
                return Err(AlephError::invalid_config(format!(
                    "capability member '{member}' is assigned to both group '{previous}' and group \
                     '{id}'; a member belongs to at most one group"
                )));
            }
            owners.insert(*member, id);
        }
    }

    Ok(())
}

// =============================================================================
// Config integration
// =============================================================================

impl Config {
    /// The group that owns `member`, if any.
    ///
    /// Returns the group ID and its definition. A member can be in at most one
    /// group (see [`validate_groups`]), so the answer is unambiguous.
    #[must_use]
    pub fn group_for_member(&self, member: GroupMember) -> Option<(&GroupId, &GroupDefinition)> {
        self.capability_groups
            .iter()
            .find(|(_, definition)| definition.members.contains(&member))
            .map(|(id, definition)| (id, definition))
    }

    /// The group's own enabled flag for `member`.
    ///
    /// A member that belongs to no group is not constrained by any group, so
    /// this reports `true` for it — the group side of
    /// `native_enabled && group_enabled`.
    #[must_use]
    pub fn group_enabled_for_member(&self, member: GroupMember) -> bool {
        self.group_for_member(member)
            .map_or(true, |(_, definition)| definition.enabled)
    }

    /// The Terminal configuration a member of the current group set actually
    /// runs under.
    ///
    /// Identical to the native `[policies.terminal]` section except for
    /// `enabled`, which is `native_enabled && group_enabled`.
    #[must_use]
    pub fn effective_terminal(&self) -> TerminalConfig {
        let mut terminal = self.policies.terminal.clone();
        terminal.enabled = terminal.enabled && self.group_enabled_for_member(GroupMember::Terminal);
        terminal
    }

    /// Whether Memory is effectively enabled.
    ///
    /// `native_enabled && group_enabled`, with the same ungrouped rule as
    /// [`Self::group_enabled_for_member`].
    #[must_use]
    pub fn effective_memory_enabled(&self) -> bool {
        self.memory.enabled && self.group_enabled_for_member(GroupMember::Memory)
    }

    /// Validate the group section of this configuration.
    pub(crate) fn validate_capability_groups(&self) -> Result<()> {
        validate_groups(&self.capability_groups)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn groups_from_toml(source: &str) -> BTreeMap<GroupId, GroupDefinition> {
        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(default)]
            capability_groups: BTreeMap<GroupId, GroupDefinition>,
        }
        toml::from_str::<Wrapper>(source)
            .expect("parse")
            .capability_groups
    }

    // -- the config section ------------------------------------------------

    /// A config file with no group section keeps the established behaviour:
    /// an empty map, no constraint on any member.
    #[test]
    fn capability_groups_default_to_empty_and_constrain_nothing() {
        let cfg: Config = toml::from_str("[general]\n").expect("parse");
        assert!(cfg.capability_groups.is_empty());
        assert!(cfg.effective_terminal().enabled);
        assert!(cfg.effective_memory_enabled());
        assert!(cfg.group_for_member(GroupMember::Terminal).is_none());
    }

    /// The group section is read as typed intent, not as opaque TOML.
    #[test]
    fn capability_groups_parse_typed_membership() {
        let groups = groups_from_toml(
            r#"
            [capability_groups.local-work]
            enabled = true
            members = ["terminal", "memory"]
            "#,
        );
        assert_eq!(groups.len(), 1);
        let (id, definition) = groups.iter().next().expect("one group");
        assert_eq!(id.as_str(), "local-work");
        assert!(definition.enabled);
        assert_eq!(definition.members.len(), 2);
        assert!(definition.members.contains(&GroupMember::Terminal));
        assert!(definition.members.contains(&GroupMember::Memory));
    }

    /// An empty section is a legal, empty group — not a parse error and not a
    /// silently dropped group.
    #[test]
    fn capability_groups_accept_an_empty_group() {
        let groups = groups_from_toml("[capability_groups.blank]\n");
        let (_, definition) = groups.iter().next().expect("one group");
        assert!(!definition.enabled);
        assert!(definition.members.is_empty());
    }

    /// The section is skipped when empty, so an untouched config file does not
    /// grow a table it never had.
    #[test]
    fn capability_groups_skip_serialization_when_empty() {
        let toml_text = toml::to_string(&Config::default()).expect("serialize");
        assert!(
            !toml_text.contains("capability_groups"),
            "an empty group section must not be emitted:\n{toml_text}"
        );
    }

    // -- validation --------------------------------------------------------

    /// The same member in two groups is refused. This is the check that keeps
    /// a member's effective enablement a single fact.
    #[test]
    fn capability_groups_reject_one_member_in_two_groups() {
        let cfg: Config = toml::from_str(
            r#"
            [capability_groups.first]
            enabled = true
            members = ["terminal"]

            [capability_groups.second]
            enabled = true
            members = ["terminal", "memory"]
            "#,
        )
        .expect("parse");
        let error = cfg.validate().expect_err("duplicate membership must fail");
        let message = error.to_string();
        assert!(
            message.contains("terminal"),
            "the error must name the member: {message}"
        );
    }

    /// Different members in different groups are fine.
    #[test]
    fn capability_groups_accept_distinct_members_per_group() {
        let cfg: Config = toml::from_str(
            r#"
            [capability_groups.first]
            enabled = true
            members = ["terminal"]

            [capability_groups.second]
            enabled = false
            members = ["memory"]
            "#,
        )
        .expect("parse");
        assert!(cfg.validate().is_ok());
    }

    /// A malformed ID never reaches a config snapshot: it fails to parse.
    #[test]
    fn capability_groups_reject_a_malformed_id() {
        for bad in [
            "Local-Work",
            "1 bad id",
            "",
            &"x".repeat(MAX_GROUP_ID_LEN + 1),
        ] {
            let source = format!("[capability_groups.{bad}]\n");
            let parsed = toml::from_str::<Config>(&source);
            assert!(
                parsed.is_err(),
                "an invalid group id must not parse: {bad:?}"
            );
        }
    }

    // -- effective state ---------------------------------------------------

    /// A disabled group closes its members even when their native flags are
    /// on. This is the whole point of the group: one switch, many members.
    #[test]
    fn capability_groups_disable_members_whose_native_flags_are_true() {
        let cfg: Config = toml::from_str(
            r#"
            [policies.terminal]
            enabled = true

            [memory]
            enabled = true

            [capability_groups.local-work]
            enabled = false
            members = ["terminal", "memory"]
            "#,
        )
        .expect("parse");
        assert!(cfg.policies.terminal.enabled);
        assert!(cfg.memory.enabled);

        assert!(!cfg.effective_terminal().enabled);
        assert!(!cfg.effective_memory_enabled());
    }

    /// An enabled group does not turn a natively-off member on.
    #[test]
    fn capability_groups_never_enable_a_natively_off_member() {
        let cfg: Config = toml::from_str(
            r#"
            [policies.terminal]
            enabled = false

            [memory]
            enabled = false

            [capability_groups.local-work]
            enabled = true
            members = ["terminal", "memory"]
            "#,
        )
        .expect("parse");
        assert!(!cfg.effective_terminal().enabled);
        assert!(!cfg.effective_memory_enabled());
    }

    /// The group's own switch is what moves the effective state; the native
    /// settings stay visible as the desired input.
    #[test]
    fn capability_groups_follow_the_group_switch() {
        let mut cfg: Config = toml::from_str(
            r#"
            [policies.terminal]
            enabled = true

            [memory]
            enabled = true

            [capability_groups.local-work]
            enabled = true
            members = ["terminal", "memory"]
            "#,
        )
        .expect("parse");
        assert!(cfg.effective_terminal().enabled);
        assert!(cfg.effective_memory_enabled());

        cfg.capability_groups
            .values_mut()
            .next()
            .expect("group")
            .enabled = false;
        assert!(!cfg.effective_terminal().enabled);
        assert!(!cfg.effective_memory_enabled());
    }

    /// `group_for_member` answers for the group that owns the member, and
    /// names the group.
    #[test]
    fn capability_groups_find_the_owning_group_of_a_member() {
        let cfg: Config = toml::from_str(
            r#"
            [capability_groups.local-work]
            enabled = true
            members = ["terminal"]
            "#,
        )
        .expect("parse");
        let (id, definition) = cfg
            .group_for_member(GroupMember::Terminal)
            .expect("terminal is grouped");
        assert_eq!(id.as_str(), "local-work");
        assert!(definition.enabled);
        assert!(cfg.group_for_member(GroupMember::Memory).is_none());
    }

    /// The rest of the Terminal section is untouched by the group: only
    /// `enabled` is derived.
    #[test]
    fn capability_groups_only_derive_the_enabled_flag() {
        let cfg: Config = toml::from_str(
            r#"
            [policies.terminal]
            enabled = true
            scrollback_lines = 200

            [capability_groups.local-work]
            enabled = false
            members = ["terminal"]
            "#,
        )
        .expect("parse");
        let effective = cfg.effective_terminal();
        assert!(!effective.enabled);
        assert_eq!(effective.scrollback_lines, 200);
        assert_eq!(
            effective.scrollback_lines,
            cfg.policies.terminal.scrollback_lines
        );
    }
}
