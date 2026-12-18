//! Both transports and the registered tool resolve current Core authority here.
use crate::{
    capability::workbench,
    gateway::{
        caller_identity::{current_caller_role, current_caller_user},
        protocol::{
            JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS, REVISION_CONFLICT, SERVICE_UNAVAILABLE,
        },
        router::SessionKey,
        server::connection::dispatch::PanelShellOrigin,
        session_store::SessionStore,
        visibility,
    },
    sync_primitives::Arc,
    workbench::{Access, Action, Command, DocumentCall, Store, WorkbenchError as Error},
};
use serde_json::{json, Value};

tokio::task_local! { pub(crate) static PANEL: PanelShellOrigin; }

fn parse(method: &str, mut params: Value) -> Result<Command, Error> {
    let action = method.strip_prefix("workbench.").ok_or(Error::Invalid)?;
    if params
        .as_object_mut()
        .ok_or(Error::Invalid)?
        .insert("action".into(), action.into())
        .is_some()
    {
        return Err(Error::Invalid);
    }
    serde_json::from_value(params).map_err(|_| Error::Invalid)
}

pub async fn handle(request: JsonRpcRequest, store: Arc<dyn SessionStore>) -> JsonRpcResponse {
    let id = request.id;
    let result = async {
        let origin = PANEL.try_with(Clone::clone).map_err(|_| Error::Denied)?;
        if current_caller_user().as_deref() != Some(origin.user_id())
            || !matches!(
                current_caller_role().as_deref(),
                Some("operator" | "member")
            )
            || crate::tools::turn_context::current_turn_context().is_some()
        {
            return Err(Error::Denied);
        }
        let command = parse(&request.method, request.params.unwrap_or_default())?;
        execute(
            store,
            command,
            origin.user_id().to_owned(),
            Some(origin),
            None,
        )
        .await
    }
    .await;
    match result {
        Ok(value) => JsonRpcResponse::success(id, value),
        Err(Error::Denied | Error::NotFound) => visibility::not_found_response(id),
        Err(Error::Conflict { current }) => JsonRpcResponse::error_with_data(
            id,
            REVISION_CONFLICT,
            "revision conflict",
            json!({"revision":current}),
        ),
        Err(Error::Database(_) | Error::Encoding(_)) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, "workbench storage unavailable")
        }
        Err(e @ Error::Unavailable(_)) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, e.to_string())
        }
        Err(e) => JsonRpcResponse::error(id, INVALID_PARAMS, e.to_string()),
    }
}

pub(crate) async fn agent(store: Arc<dyn SessionStore>, command: Command) -> Result<Value, Error> {
    let turn = crate::tools::turn_context::current_turn_context().ok_or(Error::Denied)?;
    if turn.session_key.to_key_string() != command.session()
        || turn.run_id.is_empty()
        || !matches!(turn.caller_role.as_deref(), Some("member" | "operator"))
    {
        return Err(Error::Denied);
    }
    let actor = visibility::ambient_principal().ok_or(Error::Denied)?;
    execute(store, command, actor, None, Some(turn.run_id)).await
}

fn unavailable(e: impl std::fmt::Debug) -> Error {
    Error::Unavailable(format!("{e:?}"))
}

async fn execute(
    store: Arc<dyn SessionStore>,
    command: Command,
    actor: String,
    origin: Option<PanelShellOrigin>,
    run: Option<String>,
) -> Result<Value, Error> {
    let lease = workbench::acquire().map_err(unavailable)?;
    let key = SessionKey::from_key_string(command.session())
        .filter(|key| !key.is_tool_operation() && key.to_key_string() == command.session())
        .ok_or(Error::Denied)?;
    // Re-read session authority after waiting for any previous transaction or purge.
    let guard = lease.enter().await;
    let meta = store
        .get_metadata(&key)
        .await
        .map_err(|_| Error::Denied)?
        .ok_or(Error::Denied)?;
    let access = authorize(&meta, actor.clone(), key.to_key_string())?;
    let access_project = access.project.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        lease
            .with_current(|| {
                let path = crate::utils::paths::get_data_dir()
                    .map_err(unavailable)?
                    .join("workbench.db");
                let mut store = Store::open(path)?;
                let current = || {
                    lease.validate().map_err(unavailable)?;
                    if access_project
                        .as_ref()
                        .is_some_and(|project| !crate::projects::roster::is_member(project, &actor))
                    {
                        return Err(Error::Denied);
                    }
                    origin
                        .as_ref()
                        .map(|o| o.try_effect_guard())
                        .transpose()
                        .map_err(|_| Error::Denied)
                };
                let reply = DocumentCall {
                    store: &mut store,
                    current,
                }
                .execute(access, command)?;
                if let Some(receipt) = reply.changed() {
                    crate::gateway::event_emitter::workbench::publish(receipt, run.as_deref());
                }
                Ok(serde_json::to_value(reply)?)
            })
            .map_err(unavailable)?
    })
    .await
    .map_err(unavailable)?
}

pub(crate) async fn purge(session: String) -> Result<(), Error> {
    let Some(host) = crate::capability::projection_host::projection_host() else {
        return Ok(());
    };
    let guard = host.workbench.clone().lock_owned().await;
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let path = aleph_protocol::paths::data_dir()
            .ok_or_else(|| unavailable("missing data directory"))?
            .join("workbench.db");
        if path.try_exists().map_err(unavailable)? {
            Store::open(path)?.purge(&session)?;
        }
        Ok(())
    })
    .await
    .map_err(unavailable)?
}

fn authorize(
    meta: &crate::gateway::session_store::types::SessionMetadata,
    actor: String,
    session: String,
) -> Result<Access, Error> {
    use crate::scope::ScopeId;
    if actor.trim().is_empty()
        || visibility::effective_owner(meta) != actor
        || !visibility::session_visible_to(meta, &actor)
    {
        return Err(Error::Denied);
    }
    let project = match meta.scope_id.as_deref().map(ScopeId::parse) {
        None => None,
        Some(Some(ScopeId::Personal(user))) if user == actor => None,
        Some(Some(ScopeId::Project(p))) => Some(p),
        _ => return Err(Error::Denied),
    };
    Ok(Access {
        subject: actor,
        session,
        project,
        actions: [Action::Read, Action::Edit, Action::Create].into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_requires_current_project_membership_and_owner() {
        let mut meta = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("alice".into()),
            ..Default::default()
        };
        assert!(authorize(&meta, "alice".into(), "session".into()).is_ok());
        assert!(authorize(&meta, "bob".into(), "session".into()).is_err());
        for scope in ["project:p-unrelated", "personal:bob", "project:"] {
            meta.scope_id = Some(scope.into());
            assert!(authorize(&meta, "alice".into(), "session".into()).is_err());
        }
    }
    #[test]
    fn workbench_rpc_rejects_injected_actions_mode_and_identity() {
        assert!(parse("workbench.list", json!({"session":"s"})).is_ok());
        for name in [
            "action",
            "mode",
            "workspace_v1",
            "actor",
            "subject",
            "project",
        ] {
            assert!(parse("workbench.list", json!({"session":"s",(name):"work"})).is_err());
        }
    }
}
