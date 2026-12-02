//! Events produced after the Core records a subagent transition.

use std::sync::OnceLock;

use aleph_protocol::subagent_tree::SubagentTreeEvent;
use tokio::sync::mpsc;

use crate::event::{AlephEvent, GlobalEvent, SubAgentCompletionEvent};

pub(crate) type TreeProjection = Box<dyn Fn(&SubagentTreeEvent) + Send + Sync>;

#[derive(Default)]
pub(crate) struct SubagentEvents {
    pub(crate) tree: OnceLock<TreeProjection>,
    pub(crate) completions: OnceLock<mpsc::Sender<GlobalEvent>>,
}

impl SubagentEvents {
    pub(crate) fn tree(&self, event: SubagentTreeEvent) {
        if let Some(project) = self.tree.get() {
            project(&event);
        }
    }

    pub(crate) async fn completed(
        &self,
        agent_id: &str,
        session: &str,
        event: SubAgentCompletionEvent,
    ) {
        if let Some(sender) = self.completions.get() {
            let event =
                GlobalEvent::new(agent_id, session, AlephEvent::SubAgentCompleted(event), 0);
            // The result is already durable. A closed receiver leaves it
            // available for polling and eligible recovery.
            let _ = sender.send(event).await;
        }
    }
}

/// Wall-clock unix milliseconds for tree node timestamps.
#[must_use]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
