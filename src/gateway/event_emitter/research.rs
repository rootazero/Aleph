//! Content-free invalidations for committed research revisions.

use crate::gateway::event_bus::TopicEvent;
use serde_json::json;

pub const TOPIC: &str = "research.changed";

pub(crate) fn event(session: &str, study_id: &str, revision: &str) -> TopicEvent {
    TopicEvent::new(
        TOPIC,
        json!({
            "session_key": session, "study_id": study_id, "revision": revision,
        }),
    )
}

pub fn publish(session: &str, study_id: &str, revision: &str) {
    let Some(bus) = super::gateway_event_bus() else {
        return;
    };
    if crate::capability::research::acquire().is_err() {
        return;
    }
    if let Err(error) = bus.publish_json(&event(session, study_id, revision)) {
        tracing::warn!(%error, "failed to publish research invalidation");
    }
}
