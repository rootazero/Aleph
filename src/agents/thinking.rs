//! Thinking levels — the user- and model-facing knob for LLM reasoning depth.
//!
//! # Why this matters for cost
//!
//! Reasoning tokens bill at the OUTPUT rate (the most expensive bucket), and on
//! adaptive models they are frequently the majority of a turn's output. Running
//! `low`/`off` on trivial turns and reserving `high`/`xhigh` for hard ones is
//! the single largest per-turn output-side lever available.
//!
//! # Who decides the level (R7)
//!
//! The level is **declared**, never inferred: by the user (composer / RPC
//! `thinking` param / `[execution] think_level`) or by the model itself (the
//! `self_config` tool). Nothing in Aleph reads the user's message and guesses
//! how hard the task is — that would be exactly the deterministic-code-doing-
//! the-model's-reasoning that R7 forbids.
//!
//! # This module's scope
//!
//! Just the vocabulary: the level ladder, the alias table users type, and the
//! session-metadata key the choice is persisted under. The *wire* mapping lives
//! with each protocol, which is the only layer that knows its own contract:
//!
//! - `protocols/openai_common/reasoning_effort.rs` — `reasoning_effort` + the
//!   per-model-family clamp matrix (an unsupported value is a hard 400).
//! - `protocols/anthropic/adapter.rs` — legacy `budget_tokens` vs 4.6+ adaptive
//!   `effort`.
//! - `protocols/gemini/proto_impl.rs` — `thinkingBudget` / `thinkingLevel`.
//!
//! An earlier version of this file carried a second, parallel capability matrix
//! (`supports_xhigh_thinking`, `get_supported_levels`, a `ThinkingFallbackState`
//! retry ladder, and a regex-ish parser that scraped supported levels out of
//! provider error strings). It had zero consumers, and it *contradicted* the
//! live clamp table it duplicated — it claimed o3 supports `xhigh` while
//! `reasoning_effort.rs` clamps o3 to `high`. Deleted rather than reconciled:
//! one source of truth per concern, and the wire layer owns wire facts.

pub use aleph_slot_api::ai::{normalize_think_level, ThinkLevel};

#[doc(hidden)]
pub use aleph_slot_api::ai::{dispatch_think_level, select_think_level_copy};

/// Session-metadata key under which a chosen thinking level is persisted, so
/// the choice outlives the turn that carried it (later turns send nothing; a
/// page reload reads the session back).
///
/// Twin of [`crate::config::types::policies::EXEC_TIER_SESSION_KEY`] — same
/// mechanism, same lifetime, same "the user picked this, honour it" contract.
pub const THINK_LEVEL_SESSION_KEY: &str = "think_level";
pub const THINK_LEVEL_VERSION_KEY: &str = "think_level_version";

/// Only version 2 distinguishes maximum effort from the old alias for high.
#[must_use]
pub fn stored_level(raw: &str, version: Option<u8>) -> Option<ThinkLevel> {
    match normalize_think_level(raw)? {
        ThinkLevel::Max if version != Some(2) => Some(ThinkLevel::High),
        level => Some(level),
    }
}

/// Frozen six-level vocabulary for legacy `config.get_tool_permissions` clients.
#[must_use]
pub const fn builtin_think_levels() -> &'static [crate::config::types::policies::DialPreset] {
    use crate::config::types::policies::DialPreset;
    const fn preset(level: ThinkLevel) -> DialPreset {
        DialPreset { id: level.id() }
    }
    const LEGACY: &[DialPreset] = &[
        preset(ThinkLevel::Off),
        preset(ThinkLevel::Minimal),
        preset(ThinkLevel::Low),
        preset(ThinkLevel::Medium),
        preset(ThinkLevel::High),
        preset(ThinkLevel::XHigh),
    ];
    LEGACY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_max_is_high() {
        assert_eq!(stored_level("max", None), Some(ThinkLevel::High));
        assert_eq!(stored_level(" MAX ", Some(1)), Some(ThinkLevel::High));
        assert_eq!(stored_level("4", None), Some(ThinkLevel::High));
        assert_eq!(stored_level("5", None), Some(ThinkLevel::XHigh));
        assert_eq!(stored_level("high", Some(2)), Some(ThinkLevel::High));
        assert_eq!(normalize_think_level("max"), Some(ThinkLevel::Max));
        assert_eq!(ThinkLevel::default(), ThinkLevel::Minimal);
        for level in ThinkLevel::ALL {
            assert_eq!(stored_level(level.id(), Some(2)), Some(level));
        }
    }

    #[test]
    fn legacy_builtin_ladder_stays_at_six_levels() {
        let wire: Vec<&str> = builtin_think_levels().iter().map(|p| p.id).collect();
        assert_eq!(wire, ["off", "minimal", "low", "medium", "high", "xhigh"]);
    }
}
