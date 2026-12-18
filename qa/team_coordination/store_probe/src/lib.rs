#![allow(dead_code)]

include!(concat!(env!("OUT_DIR"), "/sources.rs"));

#[cfg(feature = "store-experiment")]
mod experiment;
#[cfg(feature = "store-experiment")]
pub use experiment::run;

// The standalone probe has no capability registry. Treat the four built-in
// concrete modes as installed, while keeping invalid declarations invalid.
pub mod config {
    pub mod types {
        pub mod policies {
            pub struct SessionMode;
            impl SessionMode {
                pub fn from_id(id: &str) -> Option<Self> {
                    matches!(id, "chat" | "work" | "code" | "design").then_some(Self)
                }
            }
        }
    }
}

pub mod capability {
    pub mod mode {
        use crate::config::types::policies::SessionMode;
        pub fn require_mode(mode: SessionMode) -> Result<SessionMode, String> {
            Ok(mode)
        }
    }
}

pub mod sync_primitives {
    pub use std::sync::Arc;
}

pub mod text {
    pub fn truncate_text(text: &str, limit: usize) -> String {
        text.chars().take(limit).collect()
    }
}

pub mod gateway {
    pub mod execution_engine {
        pub const AUTHOR_USER_KEY: &str = "author_user_id";
    }
    pub mod caller_identity {
        tokio::task_local! { pub static CALLER_USER: Option<String>; }
    }
    pub mod visibility {
        pub fn ambient_principal() -> Option<String> {
            super::caller_identity::CALLER_USER
                .try_with(Clone::clone)
                .ok()
                .flatten()
        }
    }
    pub mod event_bus {
        pub struct GatewayEventBus(tokio::sync::broadcast::Sender<String>);
        impl GatewayEventBus {
            pub fn new() -> Self {
                Self(tokio::sync::broadcast::channel(1024).0)
            }
            pub fn publish_json(
                &self,
                value: &serde_json::Value,
            ) -> Result<usize, serde_json::Error> {
                Ok(self.0.send(serde_json::to_string(value)?).unwrap_or(0))
            }
            pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<String> {
                self.0.subscribe()
            }
        }
    }
}

pub mod scope {
    pub struct ScopeAttribution(String);
    impl ScopeAttribution {
        pub fn personal(user: &str) -> Self {
            Self(user.to_string())
        }
    }
    pub async fn with_scope<T>(
        scope: Option<ScopeAttribution>,
        future: impl std::future::Future<Output = T>,
    ) -> T {
        crate::gateway::caller_identity::CALLER_USER
            .scope(scope.map(|user| user.0), future)
            .await
    }
}

pub mod event {
    use std::sync::OnceLock;
    use tokio::sync::broadcast;
    pub struct GlobalBus(broadcast::Sender<GlobalEvent>);
    #[derive(Clone)]
    pub struct GlobalEvent {
        pub event: AlephEvent,
    }
    impl GlobalBus {
        pub fn global() -> &'static Self {
            static BUS: OnceLock<GlobalBus> = OnceLock::new();
            BUS.get_or_init(|| Self(broadcast::channel(1024).0))
        }
        pub async fn broadcast(&self, _: &str, _: &str, event: AlephEvent) {
            let _ = self.0.send(GlobalEvent { event });
        }
        pub fn subscribe_broadcast(&self) -> broadcast::Receiver<GlobalEvent> {
            self.0.subscribe()
        }
    }
    #[derive(Clone)]
    pub enum AlephEvent {
        TeamTaskAssigned {
            team_id: String,
            task_id: String,
            assignee_id: String,
        },
        TeamTaskUpdated {
            team_id: String,
            task_id: String,
            status: String,
            previous_status: Option<String>,
        },
        TeamTaskCompleted {
            team_id: String,
            task_id: String,
            result_summary: Option<String>,
        },
        TeamTaskFailed {
            team_id: String,
            task_id: String,
            error: String,
        },
    }
}

pub mod workflow {
    pub const WORKFLOW_NOTIFIED_KEY: &str = "workflow_notified";
    #[cfg(session_workflows)]
    pub mod archive {
        pub use crate::tasks::coordination::store::archive::ArchiveState;
    }
    // The standalone probe has no request principal, review permission or channel.
    #[cfg(session_workflows)]
    pub mod control {
        use crate::error::Result;
        use crate::tasks::coordination::{CoordTask, CoordTaskStore};
        pub const UNKNOWN: &str = "workflow_dispatch_unknown";
        pub enum WorkflowAction {
            Retry,
        }
        #[derive(Debug, Clone)]
        pub(crate) enum ReviewPermit {}
        impl ReviewPermit {
            pub(crate) fn comments(&self) -> &[String] {
                match *self {}
            }
        }
        pub async fn authorize_step(_: &dyn CoordTaskStore, _: &CoordTask) -> Result<()> {
            unreachable!("session workflow authorization requires the Core")
        }
        pub fn require_direction(_: &str, _: WorkflowAction, _: bool) -> Result<()> {
            unreachable!("session workflow authorization requires the Core")
        }
    }
    pub mod clarify {
        #[cfg(session_workflows)]
        pub use super::delivery::*;
        pub const CLARIFY_OWNER: &str = "__clarify__";
        pub const CLARIFY_META_KEY: &str = "clarify";
        pub const CLARIFY_DELIVERY_PENDING_KEY: &str = "clarify_delivery_pending";
        pub const CLARIFY_DELIVERED_AT_KEY: &str = "clarify_delivered_at";
    }
    #[cfg(session_workflows)]
    mod delivery {
        use crate::tasks::coordination::{ClaimedTask, CoordTask, CoordTaskUpdate};
        pub const DELIVERY_TIMEOUT_SECS: u64 = 30;
        pub fn awaiting_reply(_: &CoordTask) -> bool {
            unreachable!("no channel in store probe")
        }
        pub fn clarify_delivery_pending_at(_: &serde_json::Value) -> Option<u64> {
            unreachable!("no channel in store probe")
        }
        pub fn unconfirmed(_: &ClaimedTask) -> CoordTaskUpdate {
            unreachable!("no channel in store probe")
        }
    }
    pub mod compile {
        pub const WORKFLOW_STEP_KEY: &str = "workflow_step";
        pub const WORKFLOW_RUN_ID_KEY: &str = "workflow_run_id";
        pub const WORKFLOW_DEFINITION_REVISION_KEY: &str = "workflow_definition_revision";
    }
}
