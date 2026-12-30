//! Static validation is shared by persistence and composition checks.
use super::{catalog::validate_structure, WorkbenchError};
use aleph_protocol::workbench::catalog::{can_present_catalog, EmbedRole, SourceKind, Surface};

pub fn supports_catalog(version: u32) -> bool {
    can_present_catalog(version, true, true)
}

pub fn validate_composition(surface: &Surface) -> Result<(), WorkbenchError> {
    validate_structure(surface)
}

pub(super) fn source_kind(role: EmbedRole) -> SourceKind {
    use EmbedRole::*;
    match role {
        Grid | Trend => SourceKind::Sheet,
        PriceChart | RiskTable => SourceKind::Simulation,
        Paragraph => SourceKind::Document,
        Diagnostic | Diff | Verification => SourceKind::Evidence,
        Design => SourceKind::DesignDraft,
    }
}
