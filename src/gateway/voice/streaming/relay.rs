//! Owns bounded provider streams and serializes frame admission with completion.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use aleph_protocol::panel_voice::{VoiceStreamCompletion, VoiceStreamFinishResult};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{build_transcriber, StreamConfig, StreamFinish, StreamHandles, StreamingTarget};
use crate::gateway::caller_identity::current_caller_conn_id;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::gateway::visibility::ambient_principal;

const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_DELTA_TIMEOUT: Duration = Duration::from_secs(15);
const FINISH_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_ACTIVE_STREAMS: usize = 8;
const MAX_STREAMS_PER_OWNER: usize = 2;
const STREAM_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(PartialEq, Eq)]
struct StreamOwner {
    principal: Option<String>,
    connection_id: Option<String>,
}

impl StreamOwner {
    fn current() -> Self {
        Self {
            principal: ambient_principal(),
            connection_id: current_caller_conn_id(),
        }
    }
}

struct StreamEntry {
    owner: StreamOwner,
    connection: CancellationToken,
    last_activity: Instant,
    // The registry owns the sole sender. Dropping it after signaling finish
    // lets the provider drain every accepted frame, even when the queue is full.
    audio: Option<mpsc::Sender<Vec<u8>>>,
    finish: Option<oneshot::Sender<()>>,
    deadline: watch::Sender<Option<Instant>>,
    _cancel_adapter: DropGuard,
}

impl StreamEntry {
    fn is_owned_by(&self, owner: &StreamOwner) -> bool {
        self.owner == *owner && !self.connection.is_cancelled()
    }
}

/// Active streams keyed by stream ID. All RPC mutations share one admission gate.
#[derive(Default, Clone)]
pub struct StreamRegistry {
    inner: Arc<Mutex<HashMap<String, StreamEntry>>>,
}

impl StreamRegistry {
    async fn register(&self, entry: StreamEntry) -> Option<String> {
        let mut streams = self.inner.lock().await;
        if entry.connection.is_cancelled() {
            return None;
        }
        streams.retain(|_, stream| {
            !stream.connection.is_cancelled() && stream.last_activity.elapsed() < STREAM_TTL
        });
        if let Some(owner) = entry.owner.principal.as_deref() {
            let same_owner =
                |stream: &StreamEntry| stream.owner.principal.as_deref() == Some(owner);
            if streams.values().filter(|stream| same_owner(stream)).count() >= MAX_STREAMS_PER_OWNER
            {
                if let Some(oldest) = oldest_stream(&streams, same_owner) {
                    streams.remove(&oldest);
                }
            }
        }
        if streams.len() >= MAX_ACTIVE_STREAMS {
            if let Some(oldest) = oldest_stream(&streams, |_| true) {
                streams.remove(&oldest);
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        streams.insert(id.clone(), entry);
        Some(id)
    }

    /// `None` hides both unknown and foreign streams. Only `Some(true)` is an ACK.
    pub async fn admit_audio(&self, id: &str, pcm: Vec<u8>) -> Option<bool> {
        let owner = StreamOwner::current();
        let mut streams = self.inner.lock().await;
        let entry = streams
            .get_mut(id)
            .filter(|entry| entry.is_owned_by(&owner))?;
        let Some(audio) = entry.audio.as_ref() else {
            return Some(false);
        };
        entry.last_activity = Instant::now();
        let result = audio.try_send(pcm);
        if matches!(result, Err(mpsc::error::TrySendError::Full(_))) {
            tracing::debug!(stream_id = %id, "voice stream audio queue is full");
        }
        Some(result.is_ok())
    }

    pub async fn request_finish(&self, id: &str) -> VoiceStreamFinishResult {
        use VoiceStreamFinishResult::{Accepted, Unavailable, Unsupported};

        let owner = StreamOwner::current();
        let mut streams = self.inner.lock().await;
        let Some(entry) = streams
            .get_mut(id)
            .filter(|entry| entry.is_owned_by(&owner))
        else {
            return Unavailable;
        };
        if entry.audio.is_none() {
            return Accepted;
        }
        let Some(finish) = entry.finish.take() else {
            streams.remove(id);
            return Unsupported;
        };
        if finish.send(()).is_err() {
            streams.remove(id);
            return Unavailable;
        }
        entry
            .deadline
            .send_replace(Some(Instant::now() + FINISH_TIMEOUT));
        entry.audio.take();
        Accepted
    }

    pub async fn stop(&self, id: &str) {
        let owner = StreamOwner::current();
        let mut streams = self.inner.lock().await;
        if streams
            .get(id)
            .is_some_and(|entry| entry.is_owned_by(&owner))
        {
            streams.remove(id);
        }
    }

    // Removing the entry commits the receipt. A stop, revocation or eviction
    // that already removed it cannot be followed by a successful completion.
    async fn complete(
        &self,
        id: &str,
        outcome: VoiceStreamCompletion,
    ) -> Option<VoiceStreamCompletion> {
        let entry = self.inner.lock().await.remove(id)?;
        let deadline = (*entry.deadline.borrow())?;
        if entry.connection.is_cancelled() {
            return None;
        }
        Some(if Instant::now() >= deadline {
            VoiceStreamCompletion::Failed
        } else {
            outcome
        })
    }

    #[cfg(test)]
    pub(crate) async fn insert(&self, audio: mpsc::Sender<Vec<u8>>) -> String {
        let (deadline, _) = watch::channel(None);
        self.register(StreamEntry {
            owner: StreamOwner::current(),
            connection: CancellationToken::new(),
            last_activity: Instant::now(),
            audio: Some(audio),
            finish: None,
            deadline,
            _cancel_adapter: CancellationToken::new().drop_guard(),
        })
        .await
        .unwrap()
    }
}

fn oldest_stream(
    streams: &HashMap<String, StreamEntry>,
    include: impl Fn(&StreamEntry) -> bool,
) -> Option<String> {
    streams
        .iter()
        .filter(|(_, stream)| include(stream))
        .min_by_key(|(_, stream)| stream.last_activity)
        .map(|(id, _)| id.clone())
}

pub async fn start_stream(
    registry: &StreamRegistry,
    bus: Arc<GatewayEventBus>,
    connection: CancellationToken,
    target: StreamingTarget,
    config: StreamConfig,
) -> anyhow::Result<String> {
    let owner = StreamOwner::current();
    let principal = owner.principal.clone();
    let adapter = build_transcriber(target);
    let StreamHandles {
        audio_tx,
        delta_rx,
        finish,
        cancellation,
    } = tokio::select! {
        biased;
        () = connection.cancelled() => anyhow::bail!("voice connection closed"),
        opened = tokio::time::timeout(OPEN_TIMEOUT, adapter.open(config)) => opened??,
    };
    let (finish_request, finish_result) = match finish {
        Some(StreamFinish { request, result }) => (Some(request), Some(result)),
        None => (None, None),
    };
    let (deadline, finish_deadline) = watch::channel(None);
    let entry = StreamEntry {
        owner,
        connection: connection.clone(),
        last_activity: Instant::now(),
        audio: Some(audio_tx),
        finish: finish_request,
        deadline,
        _cancel_adapter: cancellation.clone().drop_guard(),
    };
    let id = registry
        .register(entry)
        .await
        .ok_or_else(|| anyhow::anyhow!("voice connection closed"))?;
    let pump = StreamPump {
        id: id.clone(),
        registry: registry.clone(),
        bus,
        principal,
        connection,
        cancellation,
        delta_rx,
        finish_result,
        finish_deadline,
    };
    tokio::spawn(pump.run());
    Ok(id)
}

struct StreamPump {
    id: String,
    registry: StreamRegistry,
    bus: Arc<GatewayEventBus>,
    principal: Option<String>,
    connection: CancellationToken,
    cancellation: CancellationToken,
    delta_rx: mpsc::Receiver<super::TranscriptDelta>,
    finish_result: Option<oneshot::Receiver<VoiceStreamCompletion>>,
    finish_deadline: watch::Receiver<Option<Instant>>,
}

impl StreamPump {
    async fn run(mut self) {
        let mut deadline = self.finish_deadline.clone();
        let finish_timeout = async move {
            let at = deadline
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|at| *at);
            if let Some(at) = at {
                tokio::time::sleep_until(at).await;
            }
        };
        let first_timeout = tokio::time::sleep(FIRST_DELTA_TIMEOUT);
        tokio::pin!(finish_timeout, first_timeout);
        let mut awaiting_first = true;
        let outcome = loop {
            tokio::select! {
                biased;
                () = self.connection.cancelled() => break VoiceStreamCompletion::Failed,
                () = self.cancellation.cancelled() => break VoiceStreamCompletion::Failed,
                () = &mut finish_timeout => break VoiceStreamCompletion::Failed,
                () = &mut first_timeout, if awaiting_first => {
                    awaiting_first = false;
                    if self.finish_deadline.borrow().is_none() {
                        break VoiceStreamCompletion::Failed;
                    }
                }
                delta = self.delta_rx.recv() => match delta {
                    Some(delta) => {
                        awaiting_first = false;
                        self.publish(serde_json::json!({
                            "stream_id": self.id,
                            "delta": delta,
                            "owner_user_id": self.principal,
                        }));
                    }
                    None => break self.finish_result.as_mut()
                        .and_then(|result| result.try_recv().ok())
                        .unwrap_or(VoiceStreamCompletion::Failed),
                },
            }
        };
        let completion = self.registry.complete(&self.id, outcome).await;
        let mut terminal = serde_json::json!({
            "stream_id": self.id,
            "closed": true,
            "owner_user_id": self.principal,
        });
        if let Some(completion) = completion {
            terminal["completion"] = serde_json::json!(completion);
        }
        self.publish(terminal);
    }

    fn publish(&self, data: serde_json::Value) {
        if let Err(error) = self
            .bus
            .publish_json(&TopicEvent::new("voice.transcribe.delta", data))
        {
            tracing::warn!(stream_id = %self.id, %error, "voice delta publish failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registry_stop_removes_and_closes_the_input() {
        let registry = StreamRegistry::default();
        let (tx, mut rx) = mpsc::channel(1);
        let id = registry.insert(tx).await;
        registry.stop(&id).await;
        assert_eq!(registry.admit_audio(&id, vec![1]).await, None);
        assert_eq!(rx.recv().await, None);
    }

    #[tokio::test]
    async fn cap_evicts_oldest_entry() {
        let registry = StreamRegistry::default();
        let mut ids = Vec::new();
        let mut receivers = Vec::new();
        for _ in 0..=MAX_ACTIVE_STREAMS {
            let (tx, rx) = mpsc::channel(1);
            ids.push(registry.insert(tx).await);
            receivers.push(rx);
        }
        assert_eq!(registry.admit_audio(&ids[0], vec![0]).await, None);
        assert_eq!(registry.admit_audio(&ids[1], vec![1]).await, Some(true));
        assert_eq!(
            registry
                .admit_audio(&ids[MAX_ACTIVE_STREAMS], vec![2])
                .await,
            Some(true)
        );
    }

    async fn finishable(
        registry: &StreamRegistry,
        connection: CancellationToken,
    ) -> (String, mpsc::Receiver<Vec<u8>>, oneshot::Receiver<()>) {
        let (audio, rx) = mpsc::channel(1);
        let (finish, request) = oneshot::channel();
        let (deadline, _) = watch::channel(None);
        let id = registry
            .register(StreamEntry {
                owner: StreamOwner::current(),
                connection,
                last_activity: Instant::now(),
                audio: Some(audio),
                finish: Some(finish),
                deadline,
                _cancel_adapter: CancellationToken::new().drop_guard(),
            })
            .await
            .unwrap();
        (id, rx, request)
    }

    #[tokio::test]
    async fn finish_drains_accepted_frames_and_rejects_later_frames() {
        let registry = StreamRegistry::default();
        let (id, mut audio, mut request) = finishable(&registry, CancellationToken::new()).await;
        assert_eq!(registry.admit_audio(&id, vec![1]).await, Some(true));
        assert_eq!(registry.admit_audio(&id, vec![2]).await, Some(false));
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        assert_eq!(registry.admit_audio(&id, vec![3]).await, Some(false));
        assert_eq!(audio.recv().await, Some(vec![1]));
        assert_eq!(audio.recv().await, None);
        assert_eq!(request.try_recv(), Ok(()));
    }

    #[tokio::test]
    async fn expired_finish_cannot_commit_even_when_provider_confirms() {
        let registry = StreamRegistry::default();
        let (id, _audio, _request) = finishable(&registry, CancellationToken::new()).await;
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        registry.inner.lock().await[&id]
            .deadline
            .send_replace(Some(Instant::now()));
        assert_eq!(
            registry
                .complete(
                    &id,
                    VoiceStreamCompletion::Confirmed {
                        text: "tail".into()
                    }
                )
                .await,
            Some(VoiceStreamCompletion::Failed)
        );
    }

    #[tokio::test]
    async fn cancellation_wins_before_commit_but_does_not_retract_a_committed_receipt() {
        let registry = StreamRegistry::default();
        let proof = VoiceStreamCompletion::Confirmed {
            text: "tail".into(),
        };
        let (id, _audio, _request) = finishable(&registry, CancellationToken::new()).await;
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        registry.stop(&id).await;
        assert_eq!(registry.complete(&id, proof.clone()).await, None);

        let connection = CancellationToken::new();
        let (id, _audio, _request) = finishable(&registry, connection.clone()).await;
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        connection.cancel();
        assert_eq!(registry.complete(&id, proof.clone()).await, None);

        let (id, _audio, _request) = finishable(&registry, CancellationToken::new()).await;
        assert_eq!(
            registry.request_finish(&id).await,
            VoiceStreamFinishResult::Accepted
        );
        let outcome = registry.complete(&id, proof.clone()).await;
        registry.stop(&id).await;
        assert_eq!(outcome, Some(proof));
    }
}
