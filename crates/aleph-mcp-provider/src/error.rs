use aleph_mcp_provider_ipc::{Diagnosis, ToolDiagnostic, WireFailure};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{McpErrorKind, classify_mcp_error};

pub(crate) type Result<T> = std::result::Result<T, EngineError>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum EngineError {
    #[error("{0}")]
    IoError(String),
    #[error("MCP request timed out")]
    Timeout { suggestion: Option<String> },
    #[error("{0}")]
    Local(Diagnosis),
    #[error("{0}")]
    Transport(Diagnosis),
    #[error("remote MCP error")]
    Remote(McpErrorKind),
    #[error("MCP tool returned an error")]
    ToolError(ToolDiagnostic),
    #[error("{0}")]
    Rejected(Diagnosis),
    #[error("subprocess cleanup could not be verified")]
    Cleanup,
}

impl EngineError {
    pub fn diagnosis(&self) -> Diagnosis {
        match self {
            Self::Local(diagnosis) | Self::Transport(diagnosis) | Self::Rejected(diagnosis) => {
                *diagnosis
            }
            Self::Timeout { .. } => Diagnosis::TimedOut,
            Self::IoError(message) => {
                classify(classify_mcp_error(message), Diagnosis::ProtocolError)
            }
            Self::Remote(kind) => classify(*kind, Diagnosis::RemoteError),
            Self::ToolError(_) => Diagnosis::RemoteError,
            Self::Cleanup => Diagnosis::Internal,
        }
    }

    pub fn wire(&self, dispatched: bool) -> WireFailure {
        let diagnosis = self.diagnosis();
        match self {
            Self::ToolError(diagnostic) => WireFailure::ToolError {
                diagnostic: diagnostic.clone(),
            },
            Self::Rejected(_) | Self::Remote(_) => WireFailure::Definitive { diagnosis },
            Self::Cleanup => WireFailure::OutcomeUnknown { diagnosis },
            _ if dispatched => WireFailure::OutcomeUnknown { diagnosis },
            _ => WireFailure::NotDispatched { diagnosis },
        }
    }
}

fn classify(kind: McpErrorKind, fallback: Diagnosis) -> Diagnosis {
    match kind {
        McpErrorKind::AuthExpired => Diagnosis::AuthExpired,
        McpErrorKind::SessionExpired => Diagnosis::SessionExpired,
        McpErrorKind::Transient => Diagnosis::Transient,
        McpErrorKind::Unknown => fallback,
    }
}

tokio::task_local! {
    pub(crate) static DISPATCHED: std::sync::Arc<AtomicBool>;
}

pub(crate) fn mark_dispatched() {
    let _ = DISPATCHED.try_with(|flag| flag.store(true, Ordering::Release));
}

pub(crate) fn transport_lost() -> EngineError {
    EngineError::Transport(Diagnosis::TransportLost)
}
