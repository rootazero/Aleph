//! A team-chat address is independent of the current speaker. The persisted
//! scope and the current roster, never the address, authorize access.
use crate::gateway::session_store::{types::SessionMetadata, SessionStore};
use crate::gateway::visibility;
use crate::routing::session_key::SessionKey;
use crate::scope::{with_scope, ScopeAttribution, ScopeId};
use crate::teams::{run_mode::TEAM_CHAT_TASK_TYPE, Team};

const PROJECT_PREFIX: &str = "team_chat_project_";
// SessionKey normalizes each component to at most 64 characters.
const DIGEST_LEN: usize = 64 - PROJECT_PREFIX.len();

pub(crate) fn is_chat_type(kind: &str) -> bool {
    kind == TEAM_CHAT_TASK_TYPE
        || kind
            .strip_prefix(PROJECT_PREFIX)
            .is_some_and(|id| id.len() == DIGEST_LEN && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

// Keep the real team ID in task_id for strategy, recovery and notice routing.
fn project_key(agent: &str, team: &str, scope: &str) -> SessionKey {
    let digest =
        crate::tasks::coordination::launch::digest(serde_json::json!([scope, team, agent]));
    SessionKey::task(
        agent,
        format!("{PROJECT_PREFIX}{}", &digest[..DIGEST_LEN]),
        team,
    )
}

pub(crate) fn project_scope(team: &Team) -> Option<&str> {
    team.scope_id
        .as_deref()
        .filter(|s| matches!(ScopeId::parse(s), Some(ScopeId::Project(_))))
}

pub(crate) async fn resolve(
    sessions: &dyn SessionStore,
    team: &Team,
    agent: &str,
) -> Option<SessionKey> {
    let key = SessionKey::task(agent, TEAM_CHAT_TASK_TYPE, &team.id);
    let Some(scope) = project_scope(team) else {
        return Some(key);
    };
    let old = sessions.get_metadata(&key).await.ok()?;
    if let Some(row) = &old {
        if row.scope_id.as_deref() == Some(scope) {
            return Some(key);
        }
        if !matches!(
            row.scope_id.as_deref().and_then(ScopeId::parse),
            Some(ScopeId::Personal(_))
        ) {
            return None;
        }
    }
    // Never relabel a private transcript. Continue using the separate room
    // even after the old personal session has been deleted.
    let separate = project_key(key.agent_id(), &team.id, scope);
    match sessions.get_metadata(&separate).await.ok()? {
        Some(row) => (row.scope_id.as_deref() == Some(scope)).then_some(separate),
        None if old.is_some() => Some(separate),
        None => Some(key),
    }
}

pub(crate) async fn ensure(
    sessions: &dyn SessionStore,
    key: &SessionKey,
    user: &str,
    scope: Option<&str>,
) -> Option<SessionMetadata> {
    if scope.is_some_and(|s| matches!(ScopeId::parse(s), Some(ScopeId::Project(_))))
        && !visibility::owner_and_scope_visible_to(None, scope, user)
    {
        return None;
    }
    let row = match sessions.get_metadata(key).await.ok()? {
        Some(row) => row,
        None => {
            let mut attr = ScopeAttribution::personal(user);
            if let Some(scope) = scope {
                attr.scope = ScopeId::parse(scope)?;
            }
            with_scope(Some(attr), sessions.get_or_create(key))
                .await
                .ok()?
        }
    };
    let expected = scope
        .map(str::to_owned)
        .unwrap_or_else(|| ScopeAttribution::personal(user).scope.render());
    (row.key == key.to_key_string()
        && (row.scope_id.as_deref() == Some(&expected)
            || scope.is_none() && row.scope_id.is_none())
        && visibility::session_visible_to(&row, user))
    .then_some(row)
}
