//! Tool error types

use std::fmt;

/// Error type for tool execution
#[derive(Debug)]
pub enum ToolError {
    /// Network error
    Network(String),
    /// Invalid arguments
    InvalidArgs(String),
    /// Execution failed
    Execution(String),
    /// Dispatch completed without a definitive result.
    OutcomeUnknown { name: String },
    /// Resource not found
    NotFound(String),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::InvalidArgs(msg) => write!(f, "Invalid arguments: {msg}"),
            Self::Execution(msg) => write!(f, "Execution error: {msg}"),
            Self::OutcomeUnknown { name } => write!(f, "The outcome of tool '{name}' is unknown"),
            Self::NotFound(msg) => write!(f, "Not found: {msg}"),
        }
    }
}

impl std::error::Error for ToolError {}

impl From<ToolError> for crate::error::AlephError {
    fn from(e: ToolError) -> Self {
        match e {
            ToolError::Network(msg) => Self::network(msg),
            ToolError::InvalidArgs(msg) => Self::tool(msg),
            ToolError::Execution(msg) => Self::tool(msg),
            ToolError::OutcomeUnknown { name } => Self::ToolOutcomeUnknown { name },
            ToolError::NotFound(msg) => Self::NotFound(msg),
        }
    }
}
