//! Publish only the identity and revision of a newly committed document.
use crate::gateway::event_bus::TopicEvent;
use aleph_protocol::workbench::Receipt;
pub const TOPIC: &str = "workbench.changed";

pub(crate) fn event(receipt: &Receipt, run: Option<&str>) -> TopicEvent {
    let mut data = serde_json::json!({"session_key":receipt.key.session,"kind":receipt.key.kind,"id":receipt.key.id,"revision":receipt.revision});
    if let Some(run) = run {
        data["run_id"] = run.into();
    }
    TopicEvent::new(TOPIC, data)
}

pub(crate) fn publish(written: &crate::workbench::Written, run: Option<&str>) {
    if let Some(bus) = super::gateway_event_bus() {
        #[derive(serde::Serialize)]
        struct Invalidation {
            #[serde(flatten)]
            event: TopicEvent,
            #[serde(skip_serializing_if = "Option::is_none")]
            catalog_version: Option<u32>,
        }
        if let Err(error) = bus.publish_json(&Invalidation {
            event: event(&written.receipt, run),
            catalog_version: written.catalog_version,
        }) {
            tracing::warn!(%error,"failed to publish workbench invalidation");
        }
    }
}
