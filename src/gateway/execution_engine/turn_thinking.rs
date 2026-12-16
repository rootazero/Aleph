//! Per-turn thinking-depth resolution — the twin of [`super::turn_permissions`].
//!
//! Same shape, same session-metadata mechanism, different knob: where
//! `turn_permissions` resolves *how much the turn is allowed to do*, this
//! resolves *how hard the model is asked to think* — and therefore what the
//! turn costs, since reasoning tokens bill at the output rate.
//!
//! Precedence (highest first):
//! 1. the value the request carried (composer pill / `chat.send` `thinking`
//!    param / the model's own `self_config` call),
//! 2. the value previously stamped on the session (so a choice outlives the
//!    turn that carried it — later turns send nothing, a page reload reads it
//!    back),
//! 3. `None` — send no thinking directive at all.
//!
//! Case 3 is deliberately NOT "some default level". Omitting the field leaves
//! each provider on its own default, which is the behaviour every Aleph release
//! to date has shipped; picking a level here instead would change how every
//! existing deployment's model reasons. The knob is opt-in.
//!
//! R7: nothing here reads the user's message. The depth is DECLARED by a human
//! or by the model; no code classifies the task's difficulty.

use super::engine::ExecutionEngine;
use super::RunRequest;
use crate::agents::thinking::{normalize_think_level, ThinkLevel, THINK_LEVEL_SESSION_KEY};
use crate::executor::ToolRegistry;
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    /// Resolve the thinking level for this turn, persisting a request-carried
    /// choice onto the session so it sticks.
    pub(super) async fn resolve_turn_think_level(
        &self,
        request: &RunRequest,
    ) -> Option<ThinkLevel> {
        let (requested, stored) = self
            .session_preference(
                request,
                THINK_LEVEL_SESSION_KEY,
                normalize_think_level,
                |v| v.id(),
            )
            .await;
        requested.or(stored)
    }
}
