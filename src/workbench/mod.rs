//! Core-owned workbench documents. Callers supply the current authorized scope.
mod formula;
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
    Copy,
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
    #[error("workbench unavailable: {0}")]
    Unavailable(String),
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

use aleph_protocol::workbench::{Document, Edit, ResourceKey};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    List {
        session: String,
    },
    Get {
        key: ResourceKey,
    },
    Create {
        document: Document,
        request_id: String,
    },
    Apply {
        edit: Edit,
    },
    Receipt {
        key: ResourceKey,
        request_id: String,
    },
}

impl Command {
    pub(crate) fn session(&self) -> &str {
        match self {
            Self::List { session } => session,
            Self::Get { key } | Self::Receipt { key, .. } => &key.session,
            Self::Create { document, .. } => &document.key.session,
            Self::Apply { edit } => &edit.key.session,
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Keys(Vec<ResourceKey>),
    Document(Document),
    Receipt(Option<Receipt>),
    Written(Receipt),
}
impl Reply {
    pub(crate) fn changed(&self) -> Option<&Receipt> {
        if let Self::Written(r) = self {
            Some(r)
        } else {
            None
        }
    }
}
pub(crate) struct DocumentCall<'a, F> {
    pub(crate) store: &'a mut Store,
    pub(crate) instance: Option<&'a str>,
    pub(crate) current: F,
}

impl<G, F: FnOnce() -> Result<G, WorkbenchError>> DocumentCall<'_, F> {
    pub(crate) fn execute(self, access: Access, command: Command) -> Result<Reply, WorkbenchError> {
        let Self {
            store,
            current,
            instance,
        } = self;
        store.retry_deletion(&access.session, instance)?;
        let commit = match command {
            Command::List { session } if session == access.session => {
                let _authority = current()?;
                return store.list(&access).map(Reply::Keys);
            }
            Command::List { .. } => return Err(WorkbenchError::Denied),
            Command::Get { key } => {
                let _authority = current()?;
                return store.get(&access, &key).map(Reply::Document);
            }
            Command::Receipt { key, request_id } => {
                let _authority = current()?;
                return store
                    .receipt(&access, &key, &request_id)
                    .map(Reply::Receipt);
            }
            Command::Create {
                document,
                request_id,
            } => store.create_commit_checked(&access, document, &request_id, current)?,
            Command::Apply { edit } => store.apply_commit_checked(&access, edit, current)?,
        };
        Ok(match commit {
            Commit::Written(r) => Reply::Written(r),
            Commit::Replay(r) => Reply::Receipt(Some(r)),
        })
    }
}
