use super::{desktop_key, AdmittedTurn, HandoffError, HandoffService};
use crate::gateway::{
    agent_instance::{AgentInstance, AgentRegistry},
    fire_gate::{session_may_act, FireVerdict},
    router::SessionKey,
    session_store::{types::SessionMetadata, SessionStore},
};
use crate::session::events::RunHandoff;
use std::sync::Arc;

/// Only server-written evidence from this job may authorize a switched chat.
pub(crate) async fn restore_turn(
    sessions: &Arc<dyn SessionStore>,
    agents: &Arc<AgentRegistry>,
    key: &SessionKey,
    proof: Option<&RunHandoff>,
) -> Result<(Option<AdmittedTurn>, Arc<AgentInstance>), HandoffError> {
    if !desktop_key(key) {
        if proof.is_some() {
            return Err(HandoffError::Conflict);
        }
        let agent = agents
            .get(key.agent_id())
            .await
            .ok_or(HandoffError::Unavailable)?;
        return Ok((None, agent));
    }

    let owner = match proof {
        Some(saved) => saved.owner_user_id.clone(),
        None => sessions
            .get_metadata(key)
            .await?
            .and_then(|row| row.owner_user_id)
            .ok_or(HandoffError::Forbidden)?,
    };
    if owner.is_empty() {
        return Err(HandoffError::Forbidden);
    }
    let (meta, binding) = HandoffService::owned_by(sessions.as_ref(), key, &owner).await?;
    let matches = match proof {
        Some(saved) => saved.agent_id == binding.agent_id && saved.revision == binding.revision,
        None => binding.revision == 0 && binding.agent_id == key.agent_id(),
    };
    if !matches {
        return Err(HandoffError::Conflict);
    }
    HandoffService::writable(&meta)?;
    check_owner_account(&meta)?;
    let agent = HandoffService::target_for(agents, &binding.agent_id, Some(&owner)).await?;
    let mut turn = AdmittedTurn::from_verified(key, binding, owner, sessions, agents)?;
    turn.seed_turn_id = proof.and_then(|saved| saved.seed_turn_id);
    Ok((Some(turn), agent))
}

pub(super) fn check_owner_account(meta: &SessionMetadata) -> Result<(), HandoffError> {
    match session_may_act(Some(meta)) {
        FireVerdict::Proceed => Ok(()),
        FireVerdict::Refused(_) => Err(HandoffError::Forbidden),
        FireVerdict::Unknown(_) => Err(HandoffError::Unavailable),
    }
}
