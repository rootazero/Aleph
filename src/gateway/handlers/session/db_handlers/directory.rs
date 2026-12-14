//! Personal directory selection. The stored hint is never used for admission.
mod creation;
#[cfg(test)]
mod consent_tests;

#[cfg(test)]
mod tests;

use crate::gateway::{
    caller_identity as caller,
    event_bus::{GatewayEventBus, TopicEvent},
    handlers::{agent::AgentRunManager, fs},
    protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS},
    router::SessionKey,
    session_store::{error::SessionStoreError, types::SessionMetadata, SessionStore},
    visibility,
};
use crate::projects::{
    resolve_directory, DirectoryBinding, DirectoryError, RunDirectory, SelectedDirectory,
};
use crate::sync_primitives::Arc;
use aleph_protocol::{DirectoryState, SessionDirectory};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

pub(crate) fn personal_key(key: &SessionKey) -> bool {
    matches!(
        key,
        SessionKey::Main { .. } | SessionKey::DirectMessage { .. }
    ) && !crate::teams::run_mode::is_team_session(key)
}

pub(crate) fn is_room(meta: &SessionMetadata) -> bool {
    matches!(
        meta.scope_id
            .as_deref()
            .and_then(crate::scope::ScopeId::parse),
        Some(crate::scope::ScopeId::Project(_))
    )
}

pub(crate) fn read_directory(meta: &SessionMetadata) -> Result<DirectoryBinding, String> {
    meta.identity_meta
        .as_ref()
        .map(|identity| DirectoryBinding::from_custom(&identity.custom))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(crate) fn checked_selection(raw: &str) -> Result<SelectedDirectory, String> {
    let selected = resolve_directory(Path::new(raw)).map_err(|e| e.code().to_owned())?;
    fs::refuse_if_denied(&selected.cwd).map_err(|_| "permission_denied".to_owned())?;
    Ok(selected)
}

fn display(binding: &DirectoryBinding, default: Option<&Path>, allowed: bool) -> SessionDirectory {
    let mut view = SessionDirectory {
        revision: binding.revision,
        state: DirectoryState::Restricted,
        cwd: None,
        project_root: None,
    };
    if allowed {
        if let Some(selection) = &binding.selection {
            view.state = if selection.available() && fs::refuse_if_denied(&selection.cwd).is_ok() {
                DirectoryState::Selected
            } else {
                DirectoryState::Unavailable
            };
            view.cwd = Some(crate::utils::paths::display_string(&selection.cwd));
            view.project_root = Some(crate::utils::paths::display_string(&selection.project_root));
        } else {
            view.state = DirectoryState::Default;
            view.cwd = default.map(crate::utils::paths::display_string);
        }
    }
    view
}

pub(crate) fn project_directory(meta: &SessionMetadata) -> Option<SessionDirectory> {
    if is_room(meta)
        || !meta
            .identity_meta
            .as_ref()?
            .custom
            .contains_key(crate::projects::DIRECTORY_KEY)
    {
        return None;
    }
    let binding = read_directory(meta).ok()?;
    Some(display(
        &binding,
        None,
        caller::caller_may_choose_directory(),
    ))
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Inspect,
    Switch,
    CheckCreate,
    Reset,
    Create,
}
#[derive(Deserialize)]
struct Params {
    session_key: String,
    action: Action,
    path: Option<String>,
    expected_revision: Option<u64>,
    confirmation: Option<String>,
}

fn candidate(path: &Path, roots: &[PathBuf], local: bool) -> Option<(PathBuf, bool)> {
    if !path.is_absolute() {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    if !fs::is_plain_child_name(name) {
        return None;
    }
    let parent = path.parent()?.canonicalize().ok()?;
    let target = parent.join(name);
    let browsable = roots.iter().any(|root| parent.starts_with(root));
    if (!local && !browsable)
        || !parent.is_dir()
        || fs::refuse_if_denied(&parent).is_err()
        || fs::refuse_if_denied(&target).is_err()
    {
        return None;
    }
    Some((target, browsable))
}

fn suggestions(target: &Path) -> Vec<String> {
    let Some(parent) = target.parent() else {
        return vec![];
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return vec![];
    };
    let needle = target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let mut options = Vec::new();
    for entry in entries.take(512).flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir())
            || fs::refuse_if_denied(&entry.path()).is_err()
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let prefix = name
            .chars()
            .zip(needle.chars())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix > 0 || name.contains(&needle) {
            options.push((
                std::cmp::Reverse(prefix),
                crate::utils::paths::display_string(&entry.path()),
            ));
        }
    }
    options.sort();
    options.into_iter().take(5).map(|(_, name)| name).collect()
}

pub async fn handle_directory(
    request: JsonRpcRequest,
    store: Arc<dyn SessionStore>,
    runs: Option<Arc<AgentRunManager>>,
    config: Option<Arc<RwLock<crate::Config>>>,
    bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let legacy = request.method == "sessions.set_project_root";
    let mut raw = request.params.unwrap_or_default();
    if legacy && raw.is_object() {
        let path = raw["project_root"].take();
        raw["action"] = if path.is_null() || path == "" {
            json!("reset")
        } else {
            json!("switch")
        };
        raw["path"] = path;
    }
    let Ok(params) = serde_json::from_value::<Params>(raw) else {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid directory request");
    };
    let Some(key) = SessionKey::from_key_string(&params.session_key) else {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid session key");
    };
    let Ok(Some(meta)) = store.get_metadata(&key).await else {
        return visibility::not_found_response(request.id);
    };
    if !visibility::session_visible(&meta) || !personal_key(&key) || is_room(&meta) {
        return visibility::not_found_response(request.id);
    }
    let Ok(binding) = read_directory(&meta) else {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid stored directory");
    };
    let allowed = caller::caller_may_choose_directory();
    let default = match runs {
        Some(manager) if allowed => match manager.directory_default(&meta.agent_id).await {
            Some(path) => Some(path),
            None => return visibility::not_found_response(request.id),
        },
        _ => None,
    };
    let response = |current: &DirectoryBinding,
                    error: Option<&str>,
                    offer: Option<(creation::Target, bool)>| {
        if legacy {
            if let Some(code) = error {
                return JsonRpcResponse::error(request.id.clone(), INVALID_PARAMS, code.to_owned());
            }
            return JsonRpcResponse::success(
                request.id.clone(),
                json!({"session_key":meta.key,"project_root":current.selection.as_ref().map(|d| &d.cwd),"updated":true}),
            );
        }
        let mut value = json!(display(current, default.as_deref(), allowed));
        if let Some(code) = error {
            value["error"] = json!(code)
        }
        if let Some((target, browse)) = offer {
            if browse {
                value["suggestions"] = json!(suggestions(&target.path));
            }
            if let Some(token) = creation::offer(target) {
                value["confirmation"] = Value::String(token)
            }
        }
        JsonRpcResponse::success(request.id.clone(), value)
    };
    if params.action == Action::Inspect {
        return response(&binding, None, None);
    }
    if !allowed {
        return response(&binding, Some("restricted"), None);
    }
    if !legacy && params.expected_revision != Some(binding.revision) {
        return response(&binding, Some("conflict"), None);
    }
    let mut created = false;
    let selection = if params.action == Action::Reset {
        None
    } else {
        let Some(path) = params.path.as_deref() else {
            return response(&binding, Some("invalid_path"), None);
        };
        let attempt = checked_selection(path);
        if params.action == Action::Create
            || attempt.as_ref().err().map(String::as_str) == Some(DirectoryError::Missing.code())
        {
            let roots = match config {
                Some(config) => fs::resolve_roots(&*config.read().await),
                None => Vec::new(),
            };
            let Some((path, browse)) = candidate(
                Path::new(path),
                &roots,
                caller::current_caller_is_loopback(),
            ) else {
                return response(&binding, Some("not_found"), None);
            };
            let Some(user) =
                caller::current_session_control_user().or_else(caller::current_caller_conn_id)
            else {
                return response(&binding, Some("not_found"), None);
            };
            let target = creation::Target {
                path,
                user,
                key: meta.key.clone(),
                revision: binding.revision,
            };
            if params.action != Action::Create {
                return response(&binding, Some("not_found"), Some((target, browse)));
            }
            if let Err(code) =
                creation::create(params.confirmation.as_deref().unwrap_or_default(), &target)
            {
                return response(&binding, Some(code), None);
            }
            created = true;
            match checked_selection(target.path.to_str().unwrap_or_default()) {
                Ok(d) if d.cwd == target.path => Some(d),
                _ => return response(&binding, Some("created_but_not_selected"), None),
            }
        } else {
            match attempt {
                Ok(_) if params.action == Action::CheckCreate => {
                    return response(&binding, Some("already_exists"), None);
                }
                Ok(d) => Some(d),
                Err(code) => return response(&binding, Some(&code), None),
            }
        }
    };
    match commit_directory(
        store.as_ref(),
        &key,
        binding.revision,
        selection,
        Some(&bus),
    )
    .await
    {
        Ok(next) => response(&next, None, None),
        Err(_) => {
            let Ok(Some(latest)) = store.get_metadata(&key).await else {
                return unreadable_after_commit(request.id, created);
            };
            if !visibility::session_visible(&latest) || is_room(&latest) {
                return visibility::not_found_response(request.id);
            }
            let Ok(current) = read_directory(&latest) else {
                return unreadable_after_commit(request.id, created);
            };
            response(
                &current,
                Some(if created {
                    "created_but_not_selected"
                } else if current.revision != params.expected_revision.unwrap_or(current.revision) {
                    "conflict"
                } else {
                    "unavailable"
                }),
                None,
            )
        }
    }
}

fn unreadable_after_commit(id: Option<Value>, created: bool) -> JsonRpcResponse {
    if created {
        JsonRpcResponse::error(id, INTERNAL_ERROR, "created_but_binding_unknown")
    } else {
        visibility::not_found_response(id)
    }
}

pub(crate) async fn commit_directory(
    store: &dyn SessionStore,
    key: &SessionKey,
    expected: u64,
    selection: Option<SelectedDirectory>,
    bus: Option<&GatewayEventBus>,
) -> Result<DirectoryBinding, SessionStoreError> {
    let next = store.compare_directory(key, expected, selection).await?;
    if let Some(bus) = bus {
        let _ = bus.publish_json(&TopicEvent::new(
            "sessions.directory.changed",
            json!({"session_key":key.to_key_string(),"revision":next.revision}),
        ));
    }
    if let Some(selected) = &next.selection {
        let path = selected.cwd.clone();
        let owner = crate::scope::ambient_owner();
        tokio::task::spawn_blocking(move || {
            if let Err(error) =
                crate::projects::ProjectStore::shared().add_for(&path, None, owner.as_deref())
            {
                tracing::debug!(%error, "project recents update failed");
            }
        });
    }
    Ok(next)
}

/// Only the trusted continuation boundary calls this after validating user intent.
pub(crate) async fn switch_model_directory(
    store: &dyn SessionStore,
    key: &SessionKey,
    path: &str,
    expected: u64,
    bus: Option<&GatewayEventBus>,
) -> Result<RunDirectory, String> {
    let meta = store
        .get_metadata(key)
        .await
        .ok()
        .flatten()
        .ok_or("session unavailable")?;
    if !personal_key(key) || is_room(&meta) || !visibility::session_visible(&meta) {
        return Err("session unavailable".into());
    }
    let selection = checked_selection(path)?;
    commit_directory(store, key, expected, Some(selection), bus)
        .await
        .map_err(|_| "directory conflict")?
        .into_run()
        .ok_or_else(|| "directory unavailable".into())
}
