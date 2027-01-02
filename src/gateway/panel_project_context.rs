// Server-owned Panel selection. ProjectStore and SecurityStore remain authoritative.

use std::collections::HashMap;

use aleph_protocol::panel::PanelProjectSelection;

use crate::extension::visibility::{canonical_root, VisibilityCtx};
use crate::gateway::security::store::{DeviceRow, SecurityStore, UserStatus, OWNER_USER_ID};
use crate::gateway::security::PANEL_DEVICE_TYPE;
use crate::projects::{authz, ProjectStatus, ProjectStore};
use crate::sync_primitives::{Arc, Mutex};

/// Only authenticated ingress constructs this; strings from RPC params are not principals.
#[derive(Clone, Debug, Default)]
pub(crate) struct PanelCallerContext {
    verified_user: Option<String>,
    device_id: Option<String>,
    local_owner: bool,
    workspace_v1: bool,
    pub(crate) workspace_sheet_v1: bool,
    pub(crate) workspace_design_v1: bool,
    pub(crate) catalog: crate::workbench::CatalogAccess,
    pub(crate) admits_chat_answer: bool,
    pub(crate) workspace_trade_v1: bool,
    pub(crate) workspace_document_v1: bool,
    pub(crate) workspace_tray: bool,
    pub(crate) desktop_ipc: bool,
}

pub(crate) fn catalog_access(
    features: &[aleph_protocol::system_hello::Feature],
) -> crate::workbench::CatalogAccess {
    use aleph_protocol::system_hello::Feature;
    let v1 =
        features.contains(&Feature::WorkspaceV1) && features.contains(&Feature::WorkspaceCatalogV1);
    crate::workbench::CatalogAccess {
        v1,
        v2: v1 && features.contains(&Feature::WorkspaceCatalogV2),
    }
}

pub(super) fn admits_chat_answer(features: &[aleph_protocol::system_hello::Feature]) -> bool {
    use aleph_protocol::system_hello::Feature;
    catalog_access(features).v2
        && features.contains(&Feature::LiveEvents)
        && features.contains(&Feature::ChatTranscript)
}

impl PanelCallerContext {
    pub(crate) fn with_features(
        mut self,
        granted: &[aleph_protocol::system_hello::Feature],
    ) -> Self {
        use aleph_protocol::system_hello::Feature;
        self.workspace_v1 = granted.contains(&Feature::WorkspaceV1);
        self.workspace_sheet_v1 = granted.contains(&Feature::WorkspaceSheetV1);
        self.workspace_design_v1 = granted.contains(&Feature::WorkspaceDesignV1);
        self.catalog = catalog_access(granted);
        self.admits_chat_answer = admits_chat_answer(granted);
        self.workspace_trade_v1 = granted.contains(&Feature::WorkspaceTradeV1);
        self.workspace_document_v1 = granted.contains(&Feature::WorkspaceDocumentV1);
        self.workspace_tray = granted.contains(&Feature::WorkspaceTray);
        self
    }

    pub(crate) fn workspace_v1(&self) -> bool {
        self.workspace_v1
    }

    pub(crate) fn has_verified_principal(&self) -> bool {
        self.verified_user.is_some()
    }

    pub(crate) fn authenticated(verified_user: Option<String>, device_id: Option<String>) -> Self {
        Self {
            verified_user,
            device_id,
            ..Self::default()
        }
    }

    pub(crate) fn local_owner() -> Self {
        Self {
            verified_user: Some(OWNER_USER_ID.to_owned()),
            device_id: None,
            local_owner: true,
            ..Self::default()
        }
    }
}

/// Explicit dispatch state; it cannot be populated from JSON-RPC params.
#[derive(Clone)]
pub(crate) struct PanelRequestContext {
    pub(crate) caller: PanelCallerContext,
    pub(crate) selector: Arc<PanelProjectSelector>,
}

pub(crate) struct PanelResolvedContext {
    pub(crate) selection: PanelProjectSelection,
    pub(crate) visibility: VisibilityCtx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PanelProjectContextError;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum SelectionKey {
    LocalOwner,
    Device(String),
}

#[derive(Clone)]
struct StoredSelection {
    // Binding provenance prevents a re-paired device inheriting another user's selection.
    user: String,
    selection: PanelProjectSelection,
}

pub(crate) struct PanelProjectSelector {
    projects: Arc<ProjectStore>,
    security: Arc<SecurityStore>,
    selections: Mutex<HashMap<SelectionKey, StoredSelection>>,
}

impl PanelProjectSelector {
    pub(crate) fn new(projects: Arc<ProjectStore>, security: Arc<SecurityStore>) -> Self {
        Self {
            projects,
            security,
            selections: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn select(
        &self,
        caller: &PanelCallerContext,
        project_id: Option<String>,
    ) -> Result<PanelProjectSelection, PanelProjectContextError> {
        let (key, user) = self.principal(caller)?;
        if let Some(id) = project_id.as_deref() {
            self.project_visibility(id, user)?;
        }
        let mut selections = self
            .selections
            .lock()
            .map_err(|_| PanelProjectContextError)?;
        let generation = selections
            .get(&key)
            .map_or(0, |entry| entry.selection.generation)
            .checked_add(1)
            .ok_or(PanelProjectContextError)?;
        let selection = PanelProjectSelection {
            project_id,
            generation,
        };
        selections.insert(
            key,
            StoredSelection {
                user: user.to_string(),
                selection: selection.clone(),
            },
        );
        Ok(selection)
    }

    pub(crate) fn resolve(
        &self,
        caller: &PanelCallerContext,
    ) -> Result<PanelResolvedContext, PanelProjectContextError> {
        // A paired identity remains current even before its first project selection.
        let principal = if caller.verified_user.is_some() {
            Some(self.principal(caller)?)
        } else {
            if let Some(device) = caller.device_id.as_deref() {
                // Compatibility is only for a currently unbound, active device.
                if self.device(device)?.user_id.is_some() {
                    return Err(PanelProjectContextError);
                }
            }
            None
        };
        let key = match &principal {
            Some((key, _)) => Some(key.clone()),
            None => caller.device_id.clone().map(SelectionKey::Device),
        };
        let selected = key
            .map(|key| {
                self.selections
                    .lock()
                    .map(|map| map.get(&key).cloned())
                    .map_err(|_| PanelProjectContextError)
            })
            .transpose()?
            .flatten();
        let Some(selected) = selected else {
            return Ok(PanelResolvedContext {
                selection: PanelProjectSelection::default(),
                visibility: VisibilityCtx::default(),
            });
        };
        let (_, user) = principal.ok_or(PanelProjectContextError)?;
        if selected.user != user {
            return Err(PanelProjectContextError);
        }
        let visibility = match selected.selection.project_id.as_deref() {
            Some(id) => self.project_visibility(id, user)?,
            None => VisibilityCtx::default(),
        };
        Ok(PanelResolvedContext {
            selection: selected.selection,
            visibility,
        })
    }

    /// Re-read both authorities on each use; a prior handshake is not a durable grant.
    fn principal<'a>(
        &self,
        caller: &'a PanelCallerContext,
    ) -> Result<(SelectionKey, &'a str), PanelProjectContextError> {
        let user_id = caller
            .verified_user
            .as_deref()
            .ok_or(PanelProjectContextError)?;
        let key = if caller.local_owner {
            SelectionKey::LocalOwner
        } else {
            let device_id = caller
                .device_id
                .as_deref()
                .ok_or(PanelProjectContextError)?;
            let device = self.device(device_id)?;
            if device.user_id.as_deref() != Some(user_id) {
                return Err(PanelProjectContextError);
            }
            SelectionKey::Device(device_id.to_owned())
        };
        let user = self
            .security
            .get_user(user_id)
            .ok()
            .flatten()
            .ok_or(PanelProjectContextError)?;
        if user.status != UserStatus::Active {
            return Err(PanelProjectContextError);
        }
        Ok((key, user_id))
    }

    fn device(&self, id: &str) -> Result<DeviceRow, PanelProjectContextError> {
        let device = self
            .security
            .get_device(id)
            .ok()
            .flatten()
            .ok_or(PanelProjectContextError)?;
        if device.revoked_at.is_some() || device.device_type.as_deref() != Some(PANEL_DEVICE_TYPE) {
            return Err(PanelProjectContextError);
        }
        Ok(device)
    }

    fn project_visibility(
        &self,
        id: &str,
        user: &str,
    ) -> Result<VisibilityCtx, PanelProjectContextError> {
        let project =
            authz::project_for(&self.projects, id, Some(user)).ok_or(PanelProjectContextError)?;
        if project.status != ProjectStatus::Active {
            return Err(PanelProjectContextError);
        }
        let workspace = project.workspace_path.ok_or(PanelProjectContextError)?;
        Ok(VisibilityCtx {
            project_root: Some(canonical_root(&workspace)),
        })
    }
}

#[cfg(test)]
#[path = "panel_project_context_tests.rs"]
mod tests;
