//! Shared compactor entry points for overflow recovery and legacy fit callers.

use crate::context::budget::ContextBudget;
use crate::context::fabric::runtime::ContextFabricError;
use crate::context::fabric::{AuthenticatedCaller, ContextFabric};
use crate::providers::message::UnifiedMessage;
use crate::session::service::SessionId;
use crate::sync_primitives::Arc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Authenticate exclusively from the host's resolved session, never a plugin
/// argument or a separately selected registry owner.
pub(crate) async fn compact_for_session(
    fabric: &ContextFabric,
    messages: &mut Vec<UnifiedMessage>,
    fresh_tail: usize,
    transient_tail: usize,
    session_id: &SessionId,
    cancel: &CancellationToken,
) -> Result<crate::context::fabric::runtime::CompactionOutcome, ContextFabricError> {
    let session_key = session_id.to_key_string();
    let caller = AuthenticatedCaller::from_host_boundary(session_key.as_str())?;
    fabric
        .compact(
            messages,
            fresh_tail,
            transient_tail,
            Some(&session_key),
            &caller,
            Some(cancel),
        )
        .await
}

/// Refresh the calibrated estimate after a reactive fit.
#[allow(clippy::too_many_arguments)]
pub async fn compact_to_fit_and_note(
    budget: Option<&Arc<Mutex<ContextBudget>>>,
    fabric: Option<&ContextFabric>,
    session_id: &SessionId,
    messages: &mut Vec<UnifiedMessage>,
    system_prompt: &str,
    budget_tool_tokens: usize,
    transient_tail: usize,
    use_llm_compactor: bool,
    cancel: &CancellationToken,
) -> Result<(), ContextFabricError> {
    if cancel.is_cancelled() {
        return Err(ContextFabricError::Cancelled);
    }
    let Some(budget) = budget else {
        return Ok(());
    };
    // Reactive fallback passes `false`: the LLM summariser was already tried
    // on the main path (and the reactive rescue cap governs it), so re-invoking
    // it here wastes a call and softens the cap. Proactive callers pass `true`
    // for a full compact (LLM summary → floor).
    let fabric = if use_llm_compactor { fabric } else { None };
    crate::context::compact::fit::compact_to_fit(
        fabric,
        budget,
        messages,
        system_prompt,
        budget_tool_tokens,
        transient_tail,
        session_id,
        cancel,
    )
    .await?;
    // Refresh `last_pressure` to the fitted prompt so a later
    // `observe_actual_usage` calibration divides the real (post-fit)
    // prompt_tokens by the post-fit estimate — not the stale pre-fit snapshot
    // `before_turn` took. Mirrors the `CompactAndContinue` path's
    // `note_compaction_effect` call and the reactive path's 3a refresh;
    // omitting it injects a spurious shrink into the tokenizer-ratio EWMA that
    // degrades every later compaction decision this run.
    budget.lock().await.note_compaction_effect(
        messages.as_slice(),
        system_prompt,
        budget_tool_tokens,
    );
    Ok(())
}

#[cfg(test)]
#[path = "directive_tests.rs"]
mod tests;
