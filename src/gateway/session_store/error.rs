use thiserror::Error;

#[derive(Debug, Error)]
pub enum SessionStoreError {
    #[error("Conflicting child session identity: {0}")]
    ChildIdentityConflict(String),
    #[error("Session directory changed (current revision {current})")]
    DirectoryConflict { current: u64 },
    #[error("Chat binding changed (current revision {current}), reread before switching")]
    ChatBindingConflict { current: u64 },
    #[error("Database error: {0}")]
    DatabaseError(String),
    #[error("Session not found: {0}")]
    NotFound(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Thinking preference or model changed")]
    ThinkingConflict,
    #[error("Unsupported operation on this backend")]
    Unsupported,
    /// The session exists but is in a terminal state (stopped) and cannot be
    /// silently resumed — the caller must explicitly reopen it first.
    #[error("Session is stopped: {0}")]
    Stopped(String),
    /// The session already exists and the operation refuses to replace it.
    ///
    /// Creation paths that can race with another writer (a checkpoint branch
    /// materializing a caller-chosen key) use this instead of overwriting:
    /// the store checks under its own lock, so the answer is decided by the
    /// store, not by a caller-side preflight that another writer can slip
    /// between.
    #[error("Session already exists: {0}")]
    AlreadyExists(String),
}
