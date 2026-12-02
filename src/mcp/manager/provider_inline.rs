//! Identity of one private, child-owned MCP admission.

use std::future::Future;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{routing::session_key::SessionKey, tools::turn_context::current_turn_context};

#[derive(Clone, Debug)]
pub(super) struct InlineMcpOwner {
    id: Uuid,
    session: SessionKey,
    run_id: String,
    revoked: CancellationToken,
}

tokio::task_local! {
    static INLINE_MCP_OWNER: Uuid;
}

/// Keep the private owner on the canonical MCP settlement task. The binding
/// still checks the child turn and revocation when the task attempts a call.
pub(crate) fn carry_inline_mcp_owner<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let owner = INLINE_MCP_OWNER.try_with(|id| *id).ok();
    async move {
        match owner {
            Some(owner) => INLINE_MCP_OWNER.scope(owner, future).await,
            None => future.await,
        }
    }
}

impl InlineMcpOwner {
    #[cfg(test)]
    pub(super) fn new(session: SessionKey, run_id: String, cancel: &CancellationToken) -> Self {
        Self {
            id: Uuid::new_v4(),
            session,
            run_id,
            revoked: cancel.child_token(),
        }
    }

    #[cfg(test)]
    pub(super) fn server_id(&self, index: usize) -> String {
        format!("inline-{}-{index}", self.id.simple())
    }

    #[cfg(test)]
    pub(super) async fn scope<F: Future>(&self, future: F) -> F::Output {
        INLINE_MCP_OWNER.scope(self.id, future).await
    }

    pub(super) fn is_current(&self) -> bool {
        !self.is_revoked()
            && matches!(INLINE_MCP_OWNER.try_with(|id| *id == self.id), Ok(true))
            && current_turn_context()
                .is_some_and(|turn| turn.session_key == self.session && turn.run_id == self.run_id)
    }

    pub(super) fn is_revoked(&self) -> bool {
        self.revoked.is_cancelled()
    }

    #[cfg(test)]
    pub(super) fn revoke(&self) {
        self.revoked.cancel();
    }

    pub(super) fn connection_cancellation(&self) -> CancellationToken {
        self.revoked.child_token()
    }

    pub(super) async fn wait_revoked(&self) {
        self.revoked.cancelled().await;
    }
}

impl PartialEq for InlineMcpOwner {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for InlineMcpOwner {}
