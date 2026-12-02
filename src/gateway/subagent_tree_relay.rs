//! Publishes live subagent tree transitions to the Gateway's panel topic.

use aleph_protocol::subagent_tree::{SubagentTreeEvent, TOPIC};

use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};

pub(crate) fn relay_one(event_bus: &GatewayEventBus, event: &SubagentTreeEvent) {
    let Ok(data) = serde_json::to_value(event) else {
        return;
    };
    let notification = TopicEvent::new(TOPIC, data).to_notification();
    if let Ok(json) = serde_json::to_string(&notification) {
        event_bus.publish(json);
    }
}
