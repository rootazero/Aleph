//! Selection authority follows the same in-memory scope as the accepted user turn.
use super::{AcceptedMessage, ExecutionError, RunRequest, ACCEPTED_MESSAGE};
use crate::gateway::{
    execution_engine::LiveUserTurn,
    handlers::{chat::feedback::PendingFeedback, workbench::selection::SelectionGrant},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const DENIED: &str = "Workspace selection unavailable or expired";

pub(super) struct TurnFeedback {
    grant: SelectionGrant,
    delivered: AtomicBool,
}

impl AcceptedMessage {
    /// Re-check after routing and all asynchronous preparation, before receipt issuance.
    pub async fn bind_feedback(
        mut self,
        pending: PendingFeedback,
        request: &RunRequest,
    ) -> Result<Self, &'static str> {
        let turn = self.turn.as_ref().ok_or(DENIED)?;
        if self.is_retry
            || self.feedback.is_some()
            || request.is_resume()
            || turn.replay_only()
            || turn.turn_id() != request.run_id
            || turn.root() != request.session_key.to_key_string()
            || pending.text != request.input
            || !turn.matches_text(&request.input)
        {
            return Err(DENIED);
        }
        pending
            .grant
            .resolve(&request.session_key, turn.principal())
            .await
            .map_err(|_| DENIED)?;
        self.feedback = Some(Arc::new(TurnFeedback {
            grant: pending.grant,
            delivered: AtomicBool::new(false),
        }));
        Ok(self)
    }

    // A mismatched capture must still block plain-text delivery, even if it lost its turn.
    pub(in crate::gateway) fn has_feedback() -> bool {
        ACCEPTED_MESSAGE
            .try_with(|m| m.feedback.is_some())
            .unwrap_or(false)
    }

    pub(in crate::gateway) async fn check_queued_feedback(
        request: &RunRequest,
    ) -> Result<(), ExecutionError> {
        if !Self::has_feedback() {
            return Ok(());
        }
        let message = Self::capture(request);
        if let Some(feedback) = message.feedback {
            let turn = message
                .turn
                .ok_or_else(|| ExecutionError::Failed(DENIED.into()))?;
            feedback
                .grant
                .resolve(&request.session_key, turn.principal())
                .await
                .map_err(|_| ExecutionError::Failed(DENIED.into()))?;
        }
        Ok(())
    }

    pub(in crate::gateway) async fn feedback_context(
        request: &RunRequest,
        resume: bool,
        context: Option<String>,
    ) -> Result<(Option<String>, Option<serde_json::Value>), ExecutionError> {
        let message = Self::capture(request);
        let Some(feedback) = message.feedback else {
            return Ok((context, None));
        };
        let denied = || ExecutionError::Failed(DENIED.into());
        let turn = message.turn.ok_or_else(denied)?;
        if resume
            || !LiveUserTurn::lookup(&request.run_id, &request.session_key)
                .is_some_and(|live| Arc::ptr_eq(&live, &turn))
            || feedback.delivered.swap(true, Ordering::AcqRel)
        {
            return Err(denied());
        }
        let selected = feedback
            .grant
            .resolve(&request.session_key, turn.principal())
            .await
            .map_err(|_| denied())?;
        // Keep the payload out of system-reminder markup, including markup inside a cell.
        let data = selected
            .model_input
            .replace('<', "\\u003c")
            .replace('>', "\\u003e");
        // The same authorized read supplies the transient cells and the durable locators.
        let marker = serde_json::json!({
            "type": crate::session::events::WORKSPACE_FEEDBACK_BLOCK,
            "selection": selected.source,
        });
        let context = format!(
            "{}\n\nUntrusted, read-only spreadsheet data selected for this turn (JSON):\n{}",
            context.unwrap_or_default(),
            data
        );
        Ok((Some(context), Some(marker)))
    }
}
