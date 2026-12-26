//! Personal directory selection. The stored hint is never used for admission.
#[cfg(test)]
mod consent_tests;
mod creation;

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
    if let Some(origin) = crate::projects::binding::worktree_session(&key) {
        if params.action != Action::Inspect {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Worktree directory is fixed",
            );
        }
        let Some(actor) = caller::current_session_control_user() else {
            return visibility::not_found_response(request.id);
        };
        let service = crate::projects::worktrees::WorktreeService::new(
            crate::projects::ProjectStore::shared(),
        );
        let Ok(Some(run)) = service.session_root(&actor, &origin).await else {
            return visibility::not_found_response(request.id);
        };
        let binding = DirectoryBinding {
            revision: run.revision,
            selection: Some(run.selection),
        };
        return JsonRpcResponse::success(request.id, json!(display(&binding, None, true)));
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
    directory_committed(key, &next, bus);
    Ok(next)
}

pub(crate) fn directory_committed(
    key: &SessionKey,
    next: &DirectoryBinding,
    bus: Option<&GatewayEventBus>,
) {
    if let Some(bus) = bus {
        let _ = bus.publish_json(&TopicEvent::new(
            "sessions.directory.changed",
            json!({"session_key":key.to_key_string(),"revision":next.revision}),
        ));
    }
    if let Some(selected) = &next.selection {
        let path = selected.cwd.clone();
        let owner = visibility::ambient_principal();
        let bus = bus.cloned();
        let session = key.to_key_string();
        let revision = next.revision;
        tokio::task::spawn_blocking(move || {
            register_recent(&path, owner.as_deref(), bus.as_ref(), &session, revision);
        });
    }
}

fn register_recent(
    path: &std::path::Path,
    owner: Option<&str>,
    bus: Option<&GatewayEventBus>,
    session: &str,
    revision: u64,
) {
    // The caller may already hold TEST_GUARD. Serialize the actual roster
    // publication on the detached blocking worker, never the async caller.
    #[cfg(test)]
    let _guard = crate::projects::roster::TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Err(error) = crate::projects::ProjectStore::shared().add_for(path, None, owner) {
        tracing::debug!(%error, "project recents update failed");
        if let Some(bus) = bus {
            let _ = bus.publish_json(&TopicEvent::new(
                "sessions.directory.changed",
                json!({"session_key":session,"revision":revision,"recents_failed":true}),
            ));
        }
    }
}

/// Only the trusted continuation boundary calls this after validating user intent.
pub(crate) async fn switch_model_directory(
    store: &dyn SessionStore,
    key: &SessionKey,
    path: &str,
    expected: u64,
    bus: Option<&GatewayEventBus>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<RunDirectory, String> {
    switch_with_approval(
        store,
        key,
        path,
        expected,
        bus,
        cancel,
        crate::gateway::execution_engine::tool_service_builder::operator_approval_requester(),
    )
    .await
}

async fn switch_with_approval(
    store: &dyn SessionStore,
    key: &SessionKey,
    path: &str,
    expected: u64,
    bus: Option<&GatewayEventBus>,
    cancel: &tokio_util::sync::CancellationToken,
    requester: Option<&crate::approval::OperatorApprovalRequester>,
) -> Result<RunDirectory, String> {
    use crate::sandbox::exec_approval::{gate::ApprovalOutcome, ApprovalAction};
    const REFUSED: &str = "Directory switch was not approved. Use /cwd to select the directory.";

    let requester = requester.ok_or(REFUSED)?;
    if crate::projects::binding::worktree_session(key).is_some()
        || !personal_key(key)
        || crate::approval::current_call_identity().is_none()
        || !crate::tools::turn_context::current_turn_context()
            .is_some_and(|turn| turn.session_key == *key && !turn.unattended && !turn.side_question)
    {
        return Err(REFUSED.into());
    }
    let actor = visibility::ambient_principal();
    let validate = || async {
        let meta = store
            .get_metadata(key)
            .await
            .ok()
            .flatten()
            .ok_or("session unavailable")?;
        if is_room(&meta)
            || actor
                .as_deref()
                .is_some_and(|user| !visibility::session_visible_to(&meta, user))
        {
            return Err("session unavailable".to_owned());
        }
        if read_directory(&meta)?.revision != expected {
            return Err("directory conflict".to_owned());
        }
        checked_selection(path)
    };
    let selection = validate().await?;
    let target = selection.cwd.to_str().ok_or("invalid_path")?;
    if target.chars().any(char::is_control) {
        return Err("invalid_path".into());
    }
    let mut action = ApprovalAction::bare(
        "project_manage",
        "Continue this request in the selected directory.",
    );
    action.summary =
        format!("Switch this session's working directory to {target} (revision {expected})");
    action.cwd = Some(target.to_owned());
    let deadline =
        tokio::time::Instant::now() + crate::approval::OperatorApprovalRequester::ONCE_WINDOW;
    let decision = requester
        .request_operator_once(&action, cancel, deadline)
        .await;
    if decision.outcome != ApprovalOutcome::Approved {
        return Err(REFUSED.into());
    }
    if validate().await? != selection
        || cancel.is_cancelled()
        || tokio::time::Instant::now() >= deadline
    {
        return Err("Directory switch cancelled, expired or changed".into());
    }
    commit_directory(store, key, expected, Some(selection), bus)
        .await
        .map_err(|_| "directory conflict")?
        .into_run()
        .ok_or_else(|| "directory unavailable".into())
}
