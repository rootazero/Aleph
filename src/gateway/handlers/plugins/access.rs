use std::future::Future;

use crate::extension::plugin_target::PluginAccess;
use crate::gateway::caller_identity::{
    current_caller_is_loopback, current_caller_role, current_caller_verified_user,
};
use crate::gateway::panel_project_context::PanelRequestContext;
use crate::gateway::{
    handlers::{agent::AgentRunManager, session},
    router::SessionKey,
    session_store::SessionStore,
    visibility,
};
use crate::projects::RunDirectory;
use crate::sync_primitives::Arc;

pub(crate) struct PluginSessions {
    pub store: Arc<dyn SessionStore>,
    pub runs: Arc<AgentRunManager>,
}

impl PluginSessions {
    async fn directory(&self, key: &str) -> Result<Option<RunDirectory>, ()> {
        let key = SessionKey::from_key_string(key).ok_or(())?;
        let meta = self
            .store
            .get_metadata(&key)
            .await
            .map_err(|_| ())?
            .ok_or(())?;
        if !visibility::session_visible(&meta) {
            return Err(());
        }
        if !session::personal_key(&key) || session::is_room(&meta) {
            return Ok(None);
        }
        let Some(run) = session::read_directory(&meta).map_err(|_| ())?.into_run() else {
            return Ok(None);
        };
        if !crate::gateway::caller_identity::caller_may_choose_directory()
            || self.runs.directory_default(&meta.agent_id).await.is_none()
        {
            return Err(());
        }
        let current =
            session::checked_selection(run.selection.cwd.to_str().ok_or(())?).map_err(|_| ())?;
        if current != run.selection {
            return Err(());
        }
        Ok(Some(run))
    }
}

// Propagate authenticated dispatch context into the existing plugin and Hub
// handlers, including closures registered through the plain handler API.
tokio::task_local! {
    static PLUGIN_ACCESS: PluginAccess;
}

pub(crate) fn is_management_method(method: &str) -> bool {
    method.starts_with("plugin.")
        || method.starts_with("plugins.")
        || method.starts_with("extensions.")
        || method.starts_with("capabilities.settings.")
}

pub(crate) fn current_plugin_access() -> PluginAccess {
    PLUGIN_ACCESS
        .try_with(Clone::clone)
        .unwrap_or_else(|_| PluginAccess::global())
}

pub(crate) async fn with_plugin_access<T>(
    context: Option<&PanelRequestContext>,
    sessions: Option<&PluginSessions>,
    session_key: Option<&serde_json::Value>,
    handle: impl Future<Output = T>,
) -> T {
    let legacy_local = current_caller_is_loopback()
        && current_caller_role().as_deref() == Some("operator")
        && current_caller_verified_user().is_none();
    let access = match context {
        Some(context) => match context.selector.resolve(&context.caller) {
            Ok(_) if legacy_local && !context.caller.has_verified_principal() => {
                PluginAccess::LocalOperator
            }
            Ok(resolved) => PluginAccess::Scoped(resolved.visibility),
            Err(_) => PluginAccess::Denied,
        },
        None if legacy_local => PluginAccess::LocalOperator,
        None => PluginAccess::global(),
    };
    let directory = match session_key {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(key)) if !matches!(access, PluginAccess::Denied) => {
            match sessions {
                Some(sessions) => sessions.directory(key).await,
                None => Err(()),
            }
        }
        Some(_) => Err(()),
    };
    with_directory_access(access, directory, handle).await
}

async fn with_directory_access<T>(
    access: PluginAccess,
    directory: Result<Option<RunDirectory>, ()>,
    handle: impl Future<Output = T>,
) -> T {
    let (run, access) = match directory {
        Err(()) => (None, PluginAccess::Denied),
        Ok(_) if matches!(access, PluginAccess::Denied) => (None, access),
        Ok(None) => (None, access),
        Ok(Some(run)) => {
            let scoped = crate::extension::visibility::VisibilityCtx {
                project_root: Some(run.selection.cwd.clone()),
            };
            (Some(run), PluginAccess::Scoped(scoped))
        }
    };
    let cwd = run.as_ref().map(|run| run.selection.cwd.clone());
    crate::projects::with_run_directory(cwd, run, PLUGIN_ACCESS.scope(access, handle)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::visibility::{ScopeKey, VisibilityCtx};
    use crate::projects::{RunDirectory, SelectedDirectory};

    #[tokio::test]
    async fn directory_layers_rpc_uses_session_evidence_only_for_this_request() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let child = root.join("child");
        std::fs::create_dir(&child).unwrap();
        let parent = ScopeKey::project(&root);
        let other = ScopeKey::project(&root.join("other"));
        let run = RunDirectory {
            revision: 7,
            selection: SelectedDirectory {
                cwd: child.clone(),
                project_root: root,
            },
        };
        let access = || PluginAccess::Scoped(VisibilityCtx::from_project_root(Some(child.clone())));
        let visible = || async {
            let access = current_plugin_access();
            (access.allows(&parent), access.allows(&other))
        };
        assert_eq!(
            with_directory_access(access(), Ok(Some(run.clone())), visible()).await,
            (true, false)
        );
        assert_eq!(
            crate::projects::with_run_directory(
                Some(child.clone()),
                Some(run.clone()),
                with_directory_access(access(), Ok(None), visible()),
            )
            .await,
            (false, false)
        );
        assert_eq!(
            with_directory_access(PluginAccess::Denied, Ok(Some(run)), visible()).await,
            (false, false)
        );
        assert!(
            !with_directory_access(access(), Err(()), async {
                current_plugin_access().allows(&ScopeKey::project(&child))
            })
            .await
        );
        assert!(crate::projects::current_directory().is_none());
    }
}
