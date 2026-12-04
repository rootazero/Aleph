use std::sync::Arc;

use crate::gateway::session_store::SessionStore;
use crate::session::service::SessionId;
use crate::session::store::{SessionEventStore, SubagentRelation};

/// Read every durable claim for this child before granting any visibility.
/// Retired spawn events still establish identity; transcript retirement does
/// not transfer ownership. The store operation never changes an existing ACL.
pub(super) async fn materialize_child(
    store: &Arc<dyn SessionStore>,
    events: &Arc<dyn SessionEventStore>,
    child: &SessionId,
) -> Result<bool, String> {
    let mut cursor = 0;
    let mut canonical: Option<SubagentRelation> = None;
    loop {
        let page = events
            .load_subagent_relations(Some(child), cursor, 256)
            .await
            .map_err(|e| e.to_string())?;
        if page.is_empty() {
            break;
        }
        for relation in page {
            if relation.cursor <= cursor || relation.child != *child {
                return Err("invalid subagent relation cursor or child".into());
            }
            cursor = relation.cursor;
            if let Some(first) = &canonical {
                if relation.parent != first.parent || relation.attribution != first.attribution {
                    return Err(format!("conflicting durable parents or ACL for {child}"));
                }
            } else {
                canonical = Some(relation);
            }
        }
    }
    let Some(relation) = canonical else {
        return Ok(false);
    };
    store
        .ensure_child_session(&relation)
        .await
        .map_err(|e| e.to_string())?;
    Ok(true)
}
