use super::super::chat_presentation::mask_and_bound_presentation;
use super::{HistoryCodeEvidence, HistoryToolSource};
use crate::builtin_tools::code_check::{CodeCheckOutput, CommandKind, ProcessStatus};
use crate::exec::masker::SecretMasker;
use crate::session::tool_execution::{ToolExecutionSettlement, ToolExecutionState};
use aleph_protocol::session_thread::{
    HistoryCheckExecution, HistoryCodeCheck, HistoryCommandKind, HistoryDiagnostic,
    HistoryProcessStatus,
};
use serde::Deserialize;

const MAX_SUMMARY_BYTES: usize = 4096;
const MAX_DIAGNOSTICS: usize = 8;

impl HistoryToolSource<'_> {
    /// Only the canonical request anchor proves uniqueness across both pages.
    pub(in super::super) fn code_evidence(
        &self,
        masker: &SecretMasker,
    ) -> Option<HistoryCodeEvidence> {
        self.request_row_id.as_ref()?;
        if self.delivery_missing
            || self.state != ToolExecutionState::Settled(ToolExecutionSettlement::Succeeded)
        {
            return None;
        }
        let result = self.result?;
        match self.name {
            "apply_patch" | "file_edit" | "file_write" => {
                let mut body = result.metadata.presentation.clone();
                if mask_and_bound_presentation(masker, &mut body) {
                    return Some(HistoryCodeEvidence::PresentationOmitted);
                }
                body.map(HistoryCodeEvidence::Changes)
            }
            "code_check" if result.metadata.presentation.is_none() => {
                check_summary(&result.value, masker).map(HistoryCodeEvidence::Check)
            }
            _ => None,
        }
    }
}

fn check_summary(value: &serde_json::Value, masker: &SecretMasker) -> Option<HistoryCodeCheck> {
    // Model-facing deliveries are flattened text, even when they resemble JSON.
    if !value.is_object() {
        return None;
    }
    let output = CodeCheckOutput::deserialize(value).ok()?;
    let execution = output.execution.map(|facts| HistoryCheckExecution {
        kind: match facts.kind {
            CommandKind::Check => HistoryCommandKind::Check,
            CommandKind::Test => HistoryCommandKind::Test,
            CommandKind::Other => HistoryCommandKind::Other,
        },
        process: match facts.process {
            ProcessStatus::NotRun => HistoryProcessStatus::NotRun,
            ProcessStatus::Exited { exit_code } => HistoryProcessStatus::Exited { exit_code },
            ProcessStatus::TimedOut => HistoryProcessStatus::TimedOut,
            ProcessStatus::Signaled { signal } => HistoryProcessStatus::Signaled { signal },
            ProcessStatus::MissingExit => HistoryProcessStatus::MissingExit,
            ProcessStatus::Failed => HistoryProcessStatus::Failed,
        },
        output_truncated: facts.output_truncated,
        drain_incomplete: facts.drain_incomplete,
    });
    let mut summary = HistoryCodeCheck {
        execution,
        diagnostics: Vec::new(),
        truncated: output.truncated || output.diagnostics.len() > MAX_DIAGNOSTICS,
    };
    for diagnostic in output.diagnostics.into_iter().take(MAX_DIAGNOSTICS) {
        if !matches!(diagnostic.severity.as_str(), "error" | "warning" | "note") {
            summary.truncated = true;
            continue;
        }
        summary.diagnostics.push(HistoryDiagnostic {
            file: bounded_text(masker, &diagnostic.file, 192, &mut summary.truncated),
            line: diagnostic.line,
            col: diagnostic.col,
            severity: diagnostic.severity,
            message: bounded_text(masker, &diagnostic.message, 384, &mut summary.truncated),
        });
    }
    // Account for JSON escaping as well as UTF-8, preserving whole diagnostics.
    while serde_json::to_vec(&summary).ok()?.len() > MAX_SUMMARY_BYTES {
        summary.diagnostics.pop()?;
        summary.truncated = true;
    }
    Some(summary)
}

fn bounded_text(masker: &SecretMasker, text: &str, limit: usize, truncated: &mut bool) -> String {
    let masked = masker.mask_cow(text);
    if masked.len() <= limit {
        return masked.into_owned();
    }
    *truncated = true;
    masked[..masked.floor_char_boundary(limit)].to_owned()
}
