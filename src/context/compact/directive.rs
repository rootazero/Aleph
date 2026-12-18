//! Host-authenticated compactor entry point for legacy fit callers.

use crate::context::fabric::runtime::ContextFabricError;
use crate::context::fabric::{AuthenticatedCaller, ContextFabric};
use crate::providers::message::UnifiedMessage;
use crate::session::service::SessionId;
use tokio_util::sync::CancellationToken;

/// Authenticate exclusively from the host's resolved session, never a plugin
/// argument or a separately selected registry owner.
pub(crate) async fn compact_for_session(
    fabric: &ContextFabric,
    messages: &mut Vec<UnifiedMessage>,
    fresh_tail: usize,
    transient_tail: usize,
    session_id: &SessionId,
    cancel: &CancellationToken,
) -> Result<crate::context::fabric::runtime::CompactionOutcome, ContextFabricError> {
    let session_key = session_id.to_key_string();
    let caller = AuthenticatedCaller::from_host_boundary(session_key.as_str())?;
    fabric
        .compact(
            messages,
            fresh_tail,
            transient_tail,
            Some(&session_key),
            &caller,
            Some(cancel),
        )
        .await
}

#[cfg(test)]
#[path = "directive_tests.rs"]
mod tests;
