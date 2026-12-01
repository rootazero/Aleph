use super::*;
use crate::capability::ownership::{OwnershipTree, VisibilityScope};
use crate::gateway::channel::{
    Attachment, Channel, ChannelCapabilities, ChannelInfo, ChannelResult, ChannelState,
    ChannelStatus, ConversationId, MessageId, OutboundMessage, SendOperation, SendResult,
};
use crate::gateway::channel_registry::binding::ChannelInitialState;
use crate::gateway::channel_registry::test_support::lifecycle_contract;
use crate::gateway::event_emitter::{EventEmitError, EventEmitter, RunSummary, StreamEvent};
use crate::gateway::inbound_context::ReplyRoute;
use crate::gateway::media::PendingMedia;
use crate::gateway::reply_emitter::{ReplyEmitter, ReplyEmitterConfig};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Open(BoundReplyTarget),
    Snapshot(String),
    Settle(String),
    Send { text: String, attachments: usize },
}

struct RecordingTransport {
    effects: Mutex<Vec<Effect>>,
    settlement: StreamSettlement,
    ordinary_indeterminate: std::sync::atomic::AtomicBool,
}

impl RecordingTransport {
    fn new(text: StreamTextOutcome, cleanup: StreamCleanupOutcome) -> Arc<Self> {
        Arc::new(Self {
            effects: Mutex::default(),
            settlement: StreamSettlement { text, cleanup },
            ordinary_indeterminate: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn make_ordinary_indeterminate(&self) {
        self.ordinary_indeterminate
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl ReplyStreamTransport for RecordingTransport {
    async fn open(&self, _id: &str, target: BoundReplyTarget) -> Result<(), ChannelError> {
        self.effects.lock().unwrap().push(Effect::Open(target));
        Ok(())
    }

    async fn snapshot(&self, _id: &str, text: String) -> Result<(), ChannelError> {
        self.effects.lock().unwrap().push(Effect::Snapshot(text));
        Ok(())
    }

    async fn settle(&self, _id: &str, text: String) -> StreamSettlement {
        self.effects.lock().unwrap().push(Effect::Settle(text));
        self.settlement
    }
}

struct RecordingChannel {
    info: ChannelInfo,
    state: ChannelState,
    transport: Arc<RecordingTransport>,
}

impl RecordingChannel {
    fn new(id: ChannelId, transport: Arc<RecordingTransport>) -> Self {
        Self {
            info: ChannelInfo {
                id,
                name: "Recording channel".into(),
                channel_type: "recording".into(),
                status: ChannelStatus::Disconnected,
                capabilities: ChannelCapabilities {
                    editing: true,
                    replies: true,
                    ..Default::default()
                },
            },
            state: ChannelState::new(8),
            transport,
        }
    }
}

#[async_trait]
impl Channel for RecordingChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.state
    }

    async fn start(&mut self) -> ChannelResult<()> {
        Ok(())
    }

    async fn stop(&mut self) -> ChannelResult<()> {
        Ok(())
    }

    fn send(&self, message: OutboundMessage) -> SendOperation {
        let transport = self.transport.clone();
        Box::pin(async move {
            transport.effects.lock().unwrap().push(Effect::Send {
                text: message.text,
                attachments: message.attachments.len(),
            });
            if transport
                .ordinary_indeterminate
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(ChannelError::DeliveryIndeterminate);
            }
            Ok(SendResult {
                message_id: MessageId::new("recorded"),
                timestamp: chrono::Utc::now(),
            })
        })
    }
}

async fn start(registry: &Arc<ChannelRegistry>, id: &ChannelId) -> BoundObservation {
    registry
        .start_bound_channel(id)
        .await
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let capture = registry.capture_bound_channel(id).await.unwrap();
    registry
        .resolve_bound_channel(capture, &VisibilityScope::default())
        .await
        .unwrap()
}

async fn registered(
    transport: Arc<RecordingTransport>,
) -> (
    Arc<ChannelRegistry>,
    Arc<OwnershipTree>,
    ChannelId,
    BoundObservation,
) {
    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let id = ChannelId::new("bound-reply");
    let channel = RecordingChannel::new(id.clone(), transport.clone());
    registry
        .register_bound_channel(
            Box::new(channel),
            lifecycle_contract().with_reply_stream(transport),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let capture = registry.capture_bound_channel(&id).await.unwrap();
    tree.register(
        capture.descriptor.id.clone(),
        capture.descriptor.owner.clone(),
        capture.descriptor.lifetime,
        capture.descriptor.visibility.clone(),
    )
    .unwrap();
    let observation = start(&registry, &id).await;
    (registry, tree, id, observation)
}

fn target(id: &ChannelId) -> BoundReplyTarget {
    BoundReplyTarget {
        channel_id: id.clone(),
        conversation_id: "chat:thread".into(),
        reply_to: Some("thread".into()),
        inbound_message_id: Some("original".into()),
    }
}

#[tokio::test]
async fn bound_reply_stream_rejects_rotated_capture() {
    let original = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    let (registry, tree, id, observation) = registered(original.clone()).await;
    let stream = registry
        .open_bound_reply_stream(observation.clone(), target(&id))
        .await
        .unwrap()
        .unwrap();
    stream.snapshot("before".into()).await.unwrap();

    let successor = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    registry
        .replace_bound_channel(
            &id,
            Box::new(RecordingChannel::new(id.clone(), successor.clone())),
            lifecycle_contract().with_reply_stream(successor.clone()),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let current = start(&registry, &id).await;
    assert!(matches!(
        registry
            .open_bound_reply_stream(observation, target(&id))
            .await,
        Err(ChannelError::NotConnected(_))
    ));
    assert!(matches!(
        stream.snapshot("after".into()).await,
        Err(ChannelError::NotConnected(_))
    ));
    assert_eq!(
        stream.settle("after".into()).await.text,
        StreamTextOutcome::Stale
    );
    assert!(successor.effects.lock().unwrap().is_empty());
    assert_eq!(
        *original.effects.lock().unwrap(),
        [Effect::Open(target(&id)), Effect::Snapshot("before".into())]
    );

    let new_stream = registry
        .open_bound_reply_stream(current, target(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        new_stream.settle("current".into()).await.text,
        StreamTextOutcome::CardConfirmed
    );
    assert_eq!(
        *successor.effects.lock().unwrap(),
        [Effect::Open(target(&id)), Effect::Settle("current".into())]
    );
}

#[tokio::test]
async fn bound_reply_stream_idle_does_not_block_retirement() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    let (registry, _tree, id, observation) = registered(transport.clone()).await;
    let stream = registry
        .open_bound_reply_stream(observation, target(&id))
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), registry.stop_channel(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stream.settle("too late".into()).await,
        StreamSettlement {
            text: StreamTextOutcome::Stale,
            cleanup: StreamCleanupOutcome::Stale,
        }
    );
    assert_eq!(
        *transport.effects.lock().unwrap(),
        [Effect::Open(target(&id))]
    );
}

async fn emit_terminal(
    transport: Arc<RecordingTransport>,
    voice_hint: bool,
    failed: bool,
) -> (ChannelId, Result<(), EventEmitError>) {
    let (registry, _tree, id, observation) = registered(transport).await;
    let media = PendingMedia::default();
    media.lock().await.push(Attachment {
        id: "media".into(),
        mime_type: "image/png".into(),
        filename: None,
        size: Some(1),
        url: None,
        path: None,
        data: Some(vec![1]),
        is_voice_note: false,
        is_video_note: false,
    });
    let emitter = ReplyEmitter::with_config(
        registry,
        ReplyRoute::new(id.clone(), ConversationId::new("chat:thread"))
            .with_reply_to(MessageId::new("thread"))
            .with_inbound_message_id(MessageId::new("original")),
        "test-bound-reply".into(),
        ReplyEmitterConfig {
            stream_enabled: true,
            voice_reply_hint: voice_hint,
            ..Default::default()
        },
        media.clone(),
    )
    .with_bound_observation(observation);
    for (index, delta) in ["part", "ial"].into_iter().enumerate() {
        emitter
            .emit(StreamEvent::ResponseChunk {
                run_id: "test-bound-reply".into(),
                seq: index as u64,
                delta: delta.into(),
                full_text: String::new(),
                chunk_index: index as u32,
                is_final: false,
                is_intermediate: false,
            })
            .await
            .unwrap();
    }
    let terminal = if failed {
        StreamEvent::RunError {
            run_id: "test-bound-reply".into(),
            seq: 2,
            error: "injected failure".into(),
            error_code: None,
            session_key: None,
        }
    } else {
        StreamEvent::RunComplete {
            run_id: "test-bound-reply".into(),
            seq: 2,
            summary: RunSummary::default(),
            total_duration_ms: 0,
        }
    };
    let result = emitter.emit(terminal.clone()).await;
    if !failed {
        emitter.emit(terminal).await.unwrap();
    }
    assert!(media.lock().await.is_empty());
    (id, result)
}

async fn emit_reply(transport: Arc<RecordingTransport>) -> (ChannelId, Result<(), EventEmitError>) {
    emit_terminal(transport, false, false).await
}

#[tokio::test]
async fn bound_reply_run_error_does_not_resend_text_after_unknown_settlement() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::UnknownOutcome,
        StreamCleanupOutcome::Complete,
    );
    transport.make_ordinary_indeterminate();
    let (id, result) = emit_terminal(transport.clone(), false, true).await;

    assert!(matches!(
        result,
        Err(EventEmitError::Delivery(
            ChannelError::DeliveryIndeterminate
        ))
    ));
    let effects = transport.effects.lock().unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { attachments: 1, .. }))
            .count(),
        1,
        "the independent media attachment is attempted once"
    );
    assert!(
        !effects.iter().any(|effect| matches!(
            effect,
            Effect::Send { text, .. } if !text.is_empty()
        )),
        "unknown text settlement must not trigger an ordinary text send"
    );
    assert!(effects.contains(&Effect::Settle("partial".into())));
    assert!(id.as_str() == "bound-reply");
}

#[tokio::test]
async fn bound_reply_voice_fallback_propagates_indeterminate_result_after_media_cleanup() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardAbsent,
        StreamCleanupOutcome::NotRequired,
    );
    transport.make_ordinary_indeterminate();
    let (_, result) = emit_terminal(transport.clone(), true, false).await;

    assert!(matches!(
        result,
        Err(EventEmitError::Delivery(
            ChannelError::DeliveryIndeterminate
        ))
    ));
    let effects = transport.effects.lock().unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { text, attachments: 0 } if text == "partial"))
            .count(),
        1,
        "the Bound voice fallback text is attempted exactly once"
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { attachments: 1, .. }))
            .count(),
        1,
        "media cleanup still runs after the indeterminate text result"
    );
}

#[tokio::test]
async fn bound_reply_settlement_cleanup_error_does_not_resend_text() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Failed,
    );
    let (id, result) = emit_reply(transport.clone()).await;
    result.unwrap();
    assert_eq!(
        *transport.effects.lock().unwrap(),
        [
            Effect::Open(target(&id)),
            Effect::Snapshot("part".into()),
            Effect::Snapshot("partial".into()),
            Effect::Settle("partial".into()),
            Effect::Send {
                text: String::new(),
                attachments: 1
            },
        ]
    );
}

#[tokio::test]
async fn bound_reply_settlement_only_retries_definitely_unsent_text() {
    for outcome in [
        StreamTextOutcome::CardAbsent,
        StreamTextOutcome::CardIncomplete,
        StreamTextOutcome::UnknownOutcome,
    ] {
        let transport = RecordingTransport::new(outcome, StreamCleanupOutcome::Complete);
        let (_, result) = emit_reply(transport.clone()).await;
        let mut expected = vec![Effect::Settle("partial".into())];
        if outcome == StreamTextOutcome::UnknownOutcome {
            assert!(matches!(
                result,
                Err(EventEmitError::Delivery(
                    ChannelError::DeliveryIndeterminate
                ))
            ));
        } else {
            result.unwrap();
            expected.push(Effect::Send {
                text: "partial".into(),
                attachments: 0,
            });
        }
        expected.push(Effect::Send {
            text: String::new(),
            attachments: 1,
        });
        assert_eq!(&transport.effects.lock().unwrap()[3..], expected.as_slice());
    }
}
