use super::error::SessionStoreError;
use super::types::SessionMetadata;
use crate::gateway::router::SessionKey;
use crate::scope::{ScopeAttribution, ScopeId};
use crate::session::store::SubagentRelation;

pub(super) fn child_metadata(
    parent: &SessionMetadata,
    relation: &SubagentRelation,
) -> Result<SessionMetadata, SessionStoreError> {
    let conflict = || SessionStoreError::ChildIdentityConflict(relation.child.to_key_string());
    if !matches!(
        relation.child,
        SessionKey::Ephemeral { .. } | SessionKey::Subagent { .. }
    ) || matches!(&relation.child, SessionKey::Subagent { parent_key, .. } if **parent_key != relation.parent)
        || relation.parent == relation.child
        || parent.key != relation.parent.to_key_string()
    {
        return Err(conflict());
    }
    let (owner_user_id, scope_id) = if let Some(attr) = &relation.attribution {
        let rendered = attr.scope.render();
        if attr.owner_user_id.is_empty()
            || matches!(&attr.scope, ScopeId::Personal(owner) if owner != &attr.owner_user_id)
            || ScopeAttribution::from_persisted(Some(&attr.owner_user_id), Some(&rendered)).as_ref()
                != Some(attr)
        {
            return Err(conflict());
        }
        // A project's roster governs visibility; its next speaker need not
        // be the creator recorded on the parent row.
        if !matches!(relation.parent, SessionKey::Group { .. })
            && (parent.scope_id.as_deref() != Some(rendered.as_str())
                || (!matches!(&attr.scope, ScopeId::Project(_))
                    && parent.owner_user_id.as_deref() != Some(attr.owner_user_id.as_str())))
        {
            return Err(conflict());
        }
        (Some(attr.owner_user_id.clone()), Some(rendered))
    } else {
        // Group scope can move without a durable scope history. Its current
        // metadata cannot establish the ACL of an older child.
        if matches!(relation.parent, SessionKey::Group { .. }) {
            return Err(conflict());
        }
        if (parent.owner_user_id.is_some() || parent.scope_id.is_some())
            && ScopeAttribution::from_persisted(
                parent.owner_user_id.as_deref(),
                parent.scope_id.as_deref(),
            )
            .is_none()
        {
            return Err(conflict());
        }
        (parent.owner_user_id.clone(), parent.scope_id.clone())
    };
    let at = chrono::DateTime::from_timestamp_millis(relation.created_at_ms)
        .ok_or_else(conflict)?
        .timestamp();
    Ok(SessionMetadata {
        key: relation.child.to_key_string(),
        agent_id: relation.child.agent_id().to_string(),
        session_type: crate::gateway::session_manager::session_type_str(&relation.child),
        created_at: at,
        last_active_at: at,
        state: Some(crate::gateway::session_manager::SessionState::Created),
        parent_session_key: Some(parent.key.clone()),
        owner_user_id,
        scope_id,
        ..Default::default()
    })
}

pub(super) fn validate_existing(
    existing: &SessionMetadata,
    expected: &SessionMetadata,
) -> Result<(), SessionStoreError> {
    if existing.parent_session_key != expected.parent_session_key
        || existing.owner_user_id != expected.owner_user_id
        || existing.scope_id != expected.scope_id
    {
        return Err(SessionStoreError::ChildIdentityConflict(
            existing.key.clone(),
        ));
    }
    Ok(())
}

pub(super) fn restore_summary<'a>(
    meta: &mut SessionMetadata,
    rows: impl IntoIterator<Item = (&'a str, &'a str, i64)>,
) {
    for (role, content, timestamp) in rows {
        meta.message_count += 1;
        if let Some(at) =
            chrono::DateTime::from_timestamp_millis(super::types::stamp_millis(timestamp))
        {
            meta.created_at = meta.created_at.min(at.timestamp());
            meta.last_active_at = meta.last_active_at.max(at.timestamp());
        }
        let content = content.trim();
        if role == "user" && !content.is_empty() && meta.derived_title.is_none() {
            meta.derived_title = Some(excerpt(content, 60));
        }
        meta.last_message_preview = Some(excerpt(content, 120));
    }
}

fn excerpt(content: &str, limit: usize) -> String {
    let mut chars = content.chars();
    let mut text: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        text.push_str("...");
    }
    text
}
