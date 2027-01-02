//! Request correlation for one socket; no transport or retry policy.

use std::{
    collections::{hash_map::Entry, HashMap},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use crate::local_ipc::DesktopReply;
use aleph_protocol::JsonRpcError;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::error::{CliError, CliResult};

type Reply = Result<Value, JsonRpcError>;

#[derive(PartialEq, Eq)]
enum Phase {
    Handshaking,
    Ready,
    Closed,
    Interrupted,
}

enum RequestProgress {
    Waiting(oneshot::Sender<Reply>),
    Abandoned,
    Resolved,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestLane {
    Ordinary,
    OwnedChatAbort,
    CaptureControl,
    ProviderCancel,
}

impl RequestLane {
    fn limit(self, ordinary: usize) -> usize {
        match self {
            Self::Ordinary => ordinary,
            Self::CaptureControl => 3,
            Self::OwnedChatAbort | Self::ProviderCancel => 1,
        }
    }

    fn uses_gateway_ordinary_capacity(self) -> bool {
        matches!(self, Self::Ordinary | Self::OwnedChatAbort)
    }
}

struct PendingRequest {
    lane: RequestLane,
    progress: RequestProgress,
    reply: DesktopReply,
}

struct Requests {
    phase: Phase,
    access_denied: bool,
    limit: usize,
    pending: HashMap<String, PendingRequest>,
}

pub(super) struct RequestState(Mutex<Requests>);

impl RequestState {
    pub(super) fn new() -> Self {
        Self(Mutex::new(Requests {
            phase: Phase::Handshaking,
            access_denied: false,
            limit: 1,
            pending: HashMap::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Requests> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn reserve(
        self: &Arc<Self>,
        id: String,
        method: &str,
        during_handshake: bool,
    ) -> CliResult<PendingCall> {
        self.reserve_in(id, method, during_handshake, RequestLane::Ordinary)
    }

    pub(super) fn reserve_in(
        self: &Arc<Self>,
        id: String,
        method: &str,
        during_handshake: bool,
        lane: RequestLane,
    ) -> CliResult<PendingCall> {
        let mut requests = self.lock();
        let expected = if during_handshake {
            Phase::Handshaking
        } else {
            Phase::Ready
        };
        if requests.phase != expected {
            return Err(CliError::Disconnected(
                "Connection not ready for request".into(),
            ));
        }
        let limit = lane.limit(requests.limit);
        let lane_full = requests.pending.len() >= limit
            && requests
                .pending
                .values()
                .filter(|entry| entry.lane == lane)
                .count()
                >= limit;
        // The exact abort bypasses the Panel turn lock, not the Gateway's
        // negotiated ordinary ceiling. Capture controls and provider cancel
        // have their own Gateway pools and are not counted here.
        let gateway_full = lane.uses_gateway_ordinary_capacity()
            && requests.pending.len() >= requests.limit
            && requests
                .pending
                .values()
                .filter(|entry| entry.lane.uses_gateway_ordinary_capacity())
                .count()
                >= requests.limit;
        if lane_full || gateway_full {
            return Err(CliError::Other("In-flight request limit reached".into()));
        }
        let Entry::Vacant(entry) = requests.pending.entry(id.clone()) else {
            return Err(CliError::Other("Duplicate in-flight request ID".into()));
        };
        let (sender, receiver) = oneshot::channel();
        entry.insert(PendingRequest {
            lane,
            progress: RequestProgress::Waiting(sender),
            reply: DesktopReply::for_method(method),
        });
        Ok(PendingCall {
            requests: self.clone(),
            id,
            receiver,
            retain_on_drop: false,
        })
    }

    #[cfg(any(unix, windows))]
    pub(super) fn expected_reply(&self, id: &str) -> Option<DesktopReply> {
        self.lock().pending.get(id).and_then(|entry| {
            (!matches!(entry.progress, RequestProgress::Resolved)).then_some(entry.reply)
        })
    }

    pub(super) fn resolve(&self, id: &str, result: Reply) {
        let mut requests = self.lock();
        // AUTH_FAILED (-32001) is defined by the Gateway alongside the shared codes.
        if matches!(&result, Err(error) if matches!(error.code,
            aleph_protocol::jsonrpc::AUTH_REQUIRED | -32001 | aleph_protocol::jsonrpc::PERMISSION_DENIED))
        {
            requests.access_denied = true;
        }
        match requests
            .pending
            .get_mut(id)
            .map(|entry| &mut entry.progress)
        {
            Some(RequestProgress::Abandoned) => {
                requests.pending.remove(id);
            }
            Some(progress @ RequestProgress::Waiting(_)) => {
                if let RequestProgress::Waiting(sender) =
                    std::mem::replace(progress, RequestProgress::Resolved)
                {
                    let _ = sender.send(result);
                }
            }
            Some(RequestProgress::Resolved) | None => {}
        }
    }

    pub(super) fn mark_ready(&self) -> bool {
        self.mark_ready_with_limit(usize::MAX)
    }

    pub(super) fn mark_ready_with_limit(&self, limit: usize) -> bool {
        let mut requests = self.lock();
        if requests.phase != Phase::Handshaking {
            return false;
        }
        requests.phase = Phase::Ready;
        requests.limit = limit;
        true
    }

    pub(super) fn is_ready(&self) -> bool {
        self.lock().phase == Phase::Ready
    }

    pub(super) fn with_ready<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        // Keep the same phase lock used by close through the action.
        let requests = self.lock();
        (requests.phase == Phase::Ready).then(action)
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(self.lock().phase, Phase::Closed | Phase::Interrupted)
    }

    pub(super) fn transport_interrupted(&self) -> bool {
        self.lock().phase == Phase::Interrupted
    }

    pub(super) fn close(&self) {
        self.retire(false);
    }

    pub(super) fn retire(&self, interrupted: bool) {
        let pending = {
            let mut requests = self.lock();
            // Publish the first terminal cause before waking any pending RPC.
            if matches!(requests.phase, Phase::Closed | Phase::Interrupted) {
                return;
            }
            requests.phase =
                if interrupted && requests.phase == Phase::Ready && !requests.access_denied {
                    Phase::Interrupted
                } else {
                    Phase::Closed
                };
            std::mem::take(&mut requests.pending)
        };
        drop(pending);
    }

    #[cfg(all(test, any(unix, windows)))]
    pub(super) fn retirement_would_block(&self) -> bool {
        matches!(self.0.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    #[cfg(test)]
    fn pending_count(&self) -> usize {
        self.lock().pending.len()
    }
}

pub(super) struct PendingCall {
    requests: Arc<RequestState>,
    id: String,
    receiver: oneshot::Receiver<Reply>,
    retain_on_drop: bool,
}

impl PendingCall {
    /// A sent request can still occupy a remote slot after the caller leaves.
    pub(super) fn retain_until_reply(&mut self) {
        self.retain_on_drop = true;
    }

    pub(super) async fn wait(mut self, timeout: Duration) -> CliResult<Reply> {
        tokio::time::timeout(timeout, &mut self.receiver)
            .await
            .map_err(|error| CliError::Timeout(error.to_string()))?
            .map_err(|error| CliError::Disconnected(error.to_string()))
    }
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        let mut requests = self.requests.lock();
        if self.retain_on_drop {
            if let Some(progress @ RequestProgress::Waiting(_)) = requests
                .pending
                .get_mut(&self.id)
                .map(|entry| &mut entry.progress)
            {
                *progress = RequestProgress::Abandoned;
                return;
            }
        }
        requests.pending.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, CliError, Duration, RequestState};

    #[cfg(any(unix, windows))]
    #[test]
    fn voice_turn_synthesis_is_correlated_only_until_reply() {
        use aleph_protocol::panel_voice::VOICE_TURN_SYNTHESIZE_METHOD;
        let synthesis_reply = Some(super::DesktopReply::VoiceSynthesis);

        let state = Arc::new(RequestState::new());
        assert!(state.mark_ready());
        let _ordinary = state.reserve("1".into(), "system.status", false).unwrap();
        let mut synthesis = state
            .reserve("2".into(), VOICE_TURN_SYNTHESIZE_METHOD, false)
            .unwrap();
        assert_eq!(
            state.expected_reply("1"),
            Some(super::DesktopReply::Ordinary)
        );
        assert_eq!(state.expected_reply("2"), synthesis_reply);
        assert_eq!(state.expected_reply("3"), None);
        synthesis.retain_until_reply();
        drop(synthesis);
        assert_eq!(state.expected_reply("2"), synthesis_reply);
        state.resolve("2", Ok(serde_json::Value::Null));
        assert_eq!(state.expected_reply("2"), None);
    }
    use serde_json::json;

    const DEADLINE: Duration = Duration::from_secs(2);

    #[tokio::test]
    async fn pending_requests_resolve_out_of_order() {
        let state = Arc::new(RequestState::new());
        assert!(state.mark_ready());
        let first = state.reserve("1".into(), "fixture", false).unwrap();
        let second = state.reserve("2".into(), "fixture", false).unwrap();
        assert!(state.reserve("1".into(), "fixture", false).is_err());
        state.resolve("2", Ok(json!("second")));
        state.resolve("1", Ok(json!("first")));
        assert_eq!(first.wait(DEADLINE).await.unwrap().unwrap(), "first");
        assert_eq!(second.wait(DEADLINE).await.unwrap().unwrap(), "second");
        assert_eq!(state.pending_count(), 0);
    }

    #[tokio::test]
    async fn first_retirement_records_loss_before_pending_calls_wake_and_denials_veto_it() {
        let handshake = RequestState::new();
        handshake.retire(true);
        assert!(!handshake.transport_interrupted());
        for code in [None, Some(-32000), Some(-32001), Some(-32008)] {
            let state = Arc::new(RequestState::new());
            assert!(state.mark_ready());
            if let Some(code) = code {
                let call = state.reserve("1".into(), "chat.history", false).unwrap();
                state.resolve(
                    "1",
                    Err(super::JsonRpcError {
                        code,
                        message: "denied".into(),
                        data: None,
                    }),
                );
                assert!(call.wait(DEADLINE).await.unwrap().is_err());
            }
            let pending = state.reserve("2".into(), "fixture", false).unwrap();
            state.retire(true);
            state.close();
            assert!(matches!(
                pending.wait(DEADLINE).await,
                Err(CliError::Disconnected(_))
            ));
            assert_eq!(state.transport_interrupted(), code.is_none());
        }
    }

    #[tokio::test]
    async fn socket_close_is_terminal_for_its_pending_calls() {
        let old = Arc::new(RequestState::new());
        let new = Arc::new(RequestState::new());
        assert!(matches!(
            old.reserve("1".into(), "fixture", false),
            Err(CliError::Disconnected(_))
        ));
        let handshake = old.reserve("handshake".into(), "fixture", true).unwrap();
        old.resolve("handshake", Ok(json!("accepted")));
        assert_eq!(handshake.wait(DEADLINE).await.unwrap().unwrap(), "accepted");
        assert!(old.mark_ready());
        assert!(new.mark_ready());
        let first = old.reserve("1".into(), "fixture", false).unwrap();
        let unanswered = old.reserve("2".into(), "fixture", false).unwrap();
        let current = new.reserve("1".into(), "fixture", false).unwrap();
        old.resolve("1", Ok(json!("old")));
        assert_eq!(first.wait(DEADLINE).await.unwrap().unwrap(), "old");
        old.close();
        old.retire(true);
        assert!(!old.transport_interrupted());
        old.resolve("1", Ok(json!("late")));
        assert!(matches!(
            unanswered.wait(DEADLINE).await,
            Err(CliError::Disconnected(_))
        ));
        assert!(!old.is_ready());
        assert!(!old.mark_ready());
        assert!(old.reserve("3".into(), "fixture", true).is_err());
        assert!(new.is_ready());
        new.resolve("1", Ok(json!("new")));
        assert_eq!(current.wait(DEADLINE).await.unwrap().unwrap(), "new");
    }

    #[tokio::test]
    async fn cancel_or_timeout_removes_only_its_reservation() {
        let state = Arc::new(RequestState::new());
        assert!(state.mark_ready());
        let aborted = state.reserve("1".into(), "fixture", false).unwrap();
        let expired = state.reserve("2".into(), "fixture", false).unwrap();
        assert_eq!(state.pending_count(), 2);
        drop(aborted);
        assert_eq!(state.pending_count(), 1);
        assert!(matches!(
            expired.wait(Duration::ZERO).await,
            Err(CliError::Timeout(_))
        ));
        assert_eq!(state.pending_count(), 0);
        let live = state.reserve("3".into(), "fixture", false).unwrap();
        state.resolve("1", Ok(json!("late")));
        state.resolve("2", Ok(json!("late")));
        state.resolve("3", Ok(json!("live")));
        assert_eq!(live.wait(DEADLINE).await.unwrap().unwrap(), "live");
        assert_eq!(state.pending_count(), 0);
    }
}
