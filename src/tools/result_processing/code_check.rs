use crate::builtin_tools::code_check::{CodeCheckOutput, CommandKind, ProcessStatus};
use crate::exec::masker::SecretMasker;
use crate::session::events::ToolOutput;
use aleph_protocol::session_thread::{
    HistoryCheckExecution, HistoryCodeCheck, HistoryCommandKind, HistoryDiagnostic,
    HistoryProcessStatus,
};
use serde::Deserialize;

const MAX_SUMMARY_BYTES: usize = 4096;
const MAX_DIAGNOSTICS: usize = 8;

/// Called only by the concrete builtin arm. The owned handler has a clone of
/// the capture frame, so consume the facts there before returning to the caller.
pub(crate) fn capture(value: &serde_json::Value) {
    let _ = super::RESULT_CAPTURE.try_with(|frame| {
        if frame.exact_name
            && frame.tool == "code_check"
            && crate::approval::current_tool_call_id().as_deref() == Some(frame.call_id.as_str())
        {
            frame.code_check.replace(summary(value));
        }
    });
}

/// Handler-supplied metadata is never evidence, even on a builtin descriptor.
pub(crate) fn attach(output: &mut ToolOutput, name: &str, builtin: bool) {
    output.metadata.code_check = if builtin && name == "code_check" {
        super::RESULT_CAPTURE
            .try_with(|frame| frame.code_check.take())
            .ok()
            .flatten()
    } else {
        None
    };
}

pub(crate) fn summary(value: &serde_json::Value) -> Option<HistoryCodeCheck> {
    if !value.is_object() {
        return None;
    }
    let masker = &SecretMasker::new();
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
