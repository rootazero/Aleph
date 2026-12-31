use super::super::chat_presentation::mask_and_bound_presentation;
use super::{HistoryCodeEvidence, HistoryToolSource};
use crate::exec::masker::SecretMasker;
use crate::session::tool_execution::{ToolExecutionSettlement, ToolExecutionState};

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
        let (_, result) = self.result?;
        match self.name {
            "apply_patch" | "file_edit" | "file_write" => {
                let mut body = result.metadata.presentation.clone();
                if mask_and_bound_presentation(masker, &mut body) {
                    return Some(HistoryCodeEvidence::PresentationOmitted);
                }
                body.map(HistoryCodeEvidence::Changes)
            }
            "code_check" if result.metadata.presentation.is_none() => result
                .metadata
                .code_check
                .clone()
                .map(HistoryCodeEvidence::Check),
            _ => None,
        }
    }
}

impl HistoryCodeEvidence {
    pub(super) fn is_available(&self) -> bool {
        match self {
            Self::Changes(aleph_protocol::Presentation::FileChanges { changes }) => {
                !changes.is_empty()
                    && changes
                        .iter()
                        .all(|change| change.unavailable.is_none() && change.hunk_line_count() > 0)
            }
            Self::Check(check) => {
                !check.truncated && (check.execution.is_some() || !check.diagnostics.is_empty())
            }
            Self::PresentationOmitted => false,
        }
    }
}
