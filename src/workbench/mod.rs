//! Core-owned workbench documents. Callers supply the current authorized scope.
mod office;
mod store;
#[cfg(test)]
mod tests;

use aleph_protocol::workbench::{Receipt, Revision};
use std::collections::HashSet;
pub use store::Store;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Action {
    Read,
    Create,
    Edit,
}

pub struct Access {
    pub(crate) subject: String,
    pub(crate) session: String,
    pub(crate) project: Option<String>,
    pub(crate) actions: HashSet<Action>,
}

#[derive(Debug)]
pub enum Commit {
    Written(Receipt),
    Replay(Receipt),
}

impl Commit {
    fn receipt(self) -> Receipt {
        match self {
            Self::Written(r) | Self::Replay(r) => r,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkbenchError {
    #[error("workbench access denied")]
    Denied,
    #[error("invalid workbench request")]
    Invalid,
    #[error("workbench document not found")]
    NotFound,
    #[error("request ID already used with different content")]
    RequestMismatch,
    #[error("revision conflict at {current:?}")]
    Conflict { current: Revision },
    #[error("workbench revision exhausted")]
    Overflow,
    #[error("workbench size limit exceeded")]
    TooLarge,
    #[error("workbench database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("workbench encoding error: {0}")]
    Encoding(#[from] serde_json::Error),
}
