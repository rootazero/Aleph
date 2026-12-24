//! Re-export shim — error classification lives in `aleph-slot-api`.
//!
//! As of P0 Task 2, the pure error classifier — `ToolErrorKind`,
//! `classify_error_str`, `classify_tool_error`, `kind_from_head`,
//! `has_status`, `contains_word`, `is_word_char`, and the
//! `CROSS_BATCH_REFUSED_CAUSE` constant — moved to
//! `aleph_slot_api::error_kind`. This file re-exports them so every
//! existing `crate::tools::error_kind::*` path keeps compiling.
//!
//! ## Single definition of `CROSS_BATCH_REFUSED_CAUSE`
//!
//! `aleph_slot_api::error_kind::CROSS_BATCH_REFUSED_CAUSE` is the
//! only definition in the crate graph. The pre-migration Core path
//! in `src/thinker/nudges.rs` re-exports it for backwards
//! compat.

pub use aleph_slot_api::error_kind::*;

/// Attach machine-readable facts without prescribing a recovery strategy.
pub(crate) fn error_facts(err: &crate::tools::service::ToolError, tool: &str) -> String {
    format!(
        "\n\n[tool_error kind={} tool={} retryable={}]",
        err.kind().label(),
        tool,
        err.is_retryable()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cancellation is a signal about the caller, not proof of an effect.
    #[test]
    fn a_cancelled_call_is_not_a_verdict_on_the_call() {
        use crate::tools::service::ToolError;

        let cancelled = ToolError::Cancelled {
            name: "bash".into(),
        };
        assert!(cancelled.is_retryable());
        assert_eq!(cancelled.kind(), ToolErrorKind::Cancelled);
        assert!(cancelled.kind().is_transient());
        assert!(error_facts(&cancelled, "bash").contains("retryable=true"));
        let failed = ToolError::Execution {
            name: "bash".into(),
            cause: "exit 1".into(),
        };
        assert!(!failed.is_retryable());
        assert!(error_facts(&failed, "bash").contains("retryable=false"));
    }
}
