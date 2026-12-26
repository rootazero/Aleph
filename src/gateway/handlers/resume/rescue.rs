//! Explicit connected-user requests only. Never registered as model tools.
use super::*;
use crate::{
    capability::recovery::{collect_evidence, Lease},
    gateway::{caller_identity as caller, handlers::session, resume_coordinator::visible_snapshot},
    providers::DefaultProviderHandle,
    session::continuity::{inspect::with_rescue_access, view::Head},
};
use aleph_protocol::sessions::RecoveryView;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    session_key: String,
    incarnation: uuid::Uuid,
    revision: u64,
    #[serde(default)]
    workspace: bool,
    #[serde(default)]
    analyze: bool,
    confirm_digest: Option<String>,
}

#[derive(PartialEq)]
struct State {
    head: Head,
    view: RecoveryView,
    root: Option<PathBuf>,
}

impl Params {
    async fn authorize(
        &self,
        manager: &dyn SessionStore,
        agents: Option<&AgentRegistry>,
    ) -> Option<State> {
        if crate::tools::turn_context::TURN_CONTEXT
            .try_with(|_| ())
            .is_ok()
            || caller::current_caller_conn_id()?.trim().is_empty()
            || !matches!(
                caller::current_caller_role().as_deref(),
                Some("member" | "operator")
            )
            || caller::current_caller_user()? != caller::current_session_control_user()?
        {
            return None;
        }
        let key = SessionKey::from_key_string(&self.session_key)?;
        let meta = manager.get_metadata(&key).await.ok()??;
        let actor = crate::scope::current_scope()?;
        if meta.owner_user_id.as_ref() != Some(&actor.owner_user_id)
            || meta.scope_id.as_ref() != Some(&actor.scope.render())
        {
            return None;
        }
        let config = match agents {
            Some(registry) => {
                let config = registry.get_config(&meta.agent_id).await?;
                if !caller::caller_may_act_as_agent(config.allowed_users.as_deref()) {
                    return None;
                }
                Some(config)
            }
            None => None,
        };
        let state = visible_snapshot(&meta).await?;
        let view = state.view;
        if view.incarnation != self.incarnation
            || view.revision != self.revision
            || !view.actions.iter().any(|a| a == "rescue")
        {
            return None;
        }
        let root = if self.workspace {
            if !caller::caller_may_choose_directory()
                || !session::personal_key(&key)
                || session::is_room(&meta)
                || !view.history_complete
            {
                return None;
            }
            let recorded = state.workspace?;
            let path = PathBuf::from(recorded.verified_path().ok()??);
            let current = session::read_directory(&meta).ok()?;
            if recorded.directory_binding().unwrap_or_default() != current {
                return None;
            }
            let allowed = match current.selection {
                Some(selection) => selection.cwd,
                None => config?.workspace,
            };
            if allowed != path {
                return None;
            }
            Some(path)
        } else {
            None
        };
        Some(State {
            head: state.head,
            view,
            root,
        })
    }
}

pub async fn handle_rescue(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
    agents: Option<Arc<AgentRegistry>>,
    providers: Option<Arc<dyn DefaultProviderHandle>>,
) -> JsonRpcResponse {
    let invalid =
        || JsonRpcResponse::error(request.id.clone(), INVALID_PARAMS, "invalid_rescue_request");
    let Ok(params) = serde_json::from_value::<Params>(request.params.unwrap_or(Value::Null)) else {
        return invalid();
    };
    match request.method.as_str() {
        "agent.rescue" if params.confirm_digest.is_none() => (),
        "agent.rescue.create" if params.confirm_digest.is_some() && !params.analyze => (),
        _ => return invalid(),
    }
    match rescue(
        params,
        manager.as_ref(),
        agents.as_deref(),
        providers.as_deref(),
    )
    .await
    {
        Some(result) => JsonRpcResponse::success(request.id, result),
        None => visibility::not_found_response(request.id),
    }
}

async fn rescue(
    params: Params,
    manager: &dyn SessionStore,
    agents: Option<&AgentRegistry>,
    providers: Option<&dyn DefaultProviderHandle>,
) -> Option<Value> {
    let lease = Lease::acquire().ok()?;
    let state = params.authorize(manager, agents).await?;
    let head = state.head.clone();
    let root = state.root.clone();
    lease.validate().ok()?;
    let mut evidence = tokio::task::spawn_blocking(move || {
        with_rescue_access(&head, root.as_deref(), |access| {
            collect_evidence(access, &head.scope, root.as_slice())
        })
    })
    .await
    .ok()?
    .ok()?;
    evidence.add_view(&state.view);
    let source = &state.head.scope;
    // Bind confirmation to the authorized evidence, never to model output.
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&(source, &state.view, params.workspace, &evidence)).ok()?,
    ));
    if params.authorize(manager, agents).await? != state {
        return None;
    }
    lease.validate().ok()?;
    if let Some(confirmation) = &params.confirm_digest {
        if confirmation != &digest {
            return None;
        }
        // The same confirmed snapshot always uses the same creation key. Its
        // durable source generation survives display-key reuse and restarts.
        let main_key = format!(
            "rescue_{}_{}_{}",
            source.incarnation, params.revision, digest
        );
        let agent = source.session.agent_id().to_owned();
        let key = SessionKey::Main {
            agent_id: agent.clone(),
            main_key: main_key.clone(),
            epoch: 0,
        };
        match manager.get_metadata(&key).await.ok()? {
            Some(row)
                if row.owner_user_id.as_ref() == Some(&source.owner)
                    && row.scope_id.as_ref() == Some(&source.workspace)
                    && visibility::session_visible(&row) =>
            {
                ()
            }
            Some(_) => return None,
            None => {
                lease.validate().ok()?;
                session::create_main(manager, agent, main_key).await.ok()?;
            }
        }
        return Some(
            json!({"session_key":key.to_key_string(), "source":{"session_key":source.session.to_key_string(),"incarnation":source.incarnation,"revision":params.revision,"digest":digest}}),
        );
    }
    if params.analyze {
        if let Some(providers) = providers {
            evidence.analyze(providers.current().as_ref()).await;
            if params.authorize(manager, agents).await? != state {
                return None;
            }
            lease.validate().ok()?;
        } else {
            evidence.missing.push("model_unavailable".into());
        }
    }
    Some(json!({"digest":digest,"evidence":evidence}))
}
