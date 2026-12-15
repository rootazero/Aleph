//! Per-turn memory-mode resolution — the fifth twin of
//! [`super::turn_permissions`], [`super::turn_thinking`], [`super::turn_mode`]
//! and [`super::turn_model`].
//!
//! Same shape, same session-metadata carrier, a fifth orthogonal knob: where
//! the tier resolves *how much the turn may do*, thinking *how hard it reasons*
//! and the mode *which tools it sees*, this resolves *what it is told it
//! already knows* — whether curated memory, the wiki orientation index and
//! per-query recall are injected into the prompt.
//!
//! Precedence (highest first):
//! 1. the value the request carried (`chat.send` / `agent.run` `memory` param,
//!    the TUI's `/memory`),
//! 2. the value previously stamped on the session — so a conversation muted
//!    yesterday is still muted when the terminal reopens, which is the entire
//!    point of the knob,
//! 3. the global `[memory] enabled`, read LIVE so a config change reaches the
//!    very next turn.
//!
//! # `[memory] enabled` gets a consumer here, for the first time
//!
//! That flag is documented in `MEMORY_SYSTEM.md` as the "master switch", is
//! surfaced by `config/ui_hints`, and is logged at startup by both
//! `config::load` and `config::validate` — and before this module **nothing
//! read it to decide anything**. The gate at `assembler/hybrid.rs` reads
//! `[memory.assembler] enabled`, a different flag with a narrower meaning
//! (whether hybrid retrieval runs), so an install that set the master switch to
//! `false` still had its curated memory and note index folded into every
//! prompt.
//!
//! Honoring it is a **behaviour change** for exactly those installs, and the
//! honest direction: a switch that a user set, that documents itself as a
//! master switch, and that changes nothing, is worse than one that does not
//! exist. It is stated in FEATURE_LOCATOR §5.23 rather than left for someone
//! to discover as a regression.
//!
//! R7: nothing here reads the user's message. Whether a conversation wants
//! memory is DECLARED by a human (or by the model's own R8 tool call); no code
//! infers it from what is being discussed.

use super::engine::ExecutionEngine;
use super::RunRequest;
use crate::executor::ToolRegistry;
use crate::memory::session_memory_mode::{
    resolve_memory_mode, MemoryMode, MEMORY_MODE_SESSION_KEY,
};
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    /// Resolve the memory mode for this turn, persisting a request-carried
    /// choice onto the session so it sticks across turns and restarts.
    pub(super) async fn resolve_turn_memory_mode(&self, request: &RunRequest) -> MemoryMode {
        let global_enabled = match self.app_config.as_ref() {
            Some(cfg) => cfg.read().await.effective_memory_enabled(),
            // No config handle (tests, embedded): the shipped default is on,
            // matching every release before this knob existed. Defaulting to
            // off here would silently strip memory from deployments that never
            // asked for the knob at all.
            None => true,
        };
        let (requested, stored) = self
            .session_preference(
                request,
                MEMORY_MODE_SESSION_KEY,
                MemoryMode::from_id,
                MemoryMode::id,
            )
            .await;
        resolve_memory_mode(global_enabled, requested, stored)
    }
}
