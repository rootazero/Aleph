//! Directory changes run inside the backend's metadata write lock.

use super::error::SessionStoreError;
use crate::gateway::session_manager::SessionIdentityMeta;
use crate::projects::{DirectoryBinding, SelectedDirectory, DIRECTORY_KEY};

pub(super) fn advance(
    identity: &mut SessionIdentityMeta,
    expected: u64,
    selection: Option<SelectedDirectory>,
) -> Result<DirectoryBinding, SessionStoreError> {
    let current = DirectoryBinding::from_custom(&identity.custom)
        .map_err(SessionStoreError::DatabaseError)?
        .revision;
    if current != expected {
        return Err(SessionStoreError::DirectoryConflict { current });
    }
    let revision = current.checked_add(1).ok_or_else(|| {
        SessionStoreError::DatabaseError("Session directory revision exhausted".into())
    })?;
    let next = DirectoryBinding {
        revision,
        selection,
    };
    next.write_custom(&mut identity.custom)
        .map_err(SessionStoreError::DatabaseError)?;
    Ok(next)
}

/// Even a reset leaves a binding. A legacy writer may never recreate its hint.
pub(crate) fn set_legacy_hint(identity: &mut SessionIdentityMeta, root: Option<&str>) -> bool {
    if identity.custom.contains_key(DIRECTORY_KEY) {
        return false;
    }
    match root.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => {
            identity.custom.insert("project_root".into(), path.into());
        }
        None => {
            identity.custom.remove("project_root");
        }
    }
    true
}
