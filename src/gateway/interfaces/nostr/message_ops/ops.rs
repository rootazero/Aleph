//! Nostr relay connection loop and message operations.

use crate::gateway::channel::{ChannelError, ChannelId, ChannelResult, InboundMessageSender};

/// One publish attempt; completion means the relay accepted the event.
pub struct PublishCommand {
    pub(crate) event_id: String,
    pub(crate) raw: crate::gateway::interfaces::queued_write::QueuedWrite,
    pub(crate) result: tokio::sync::oneshot::Sender<ChannelResult<()>>,
}

// Once a WebSocket accepts a frame, cancellation can require closing it.
// Keep reading earlier acknowledgements before risking that connection.
async fn next_publish(
    queue: &mut tokio::sync::mpsc::Receiver<PublishCommand>,
    held: &mut Option<PublishCommand>,
    awaiting_ack: bool,
) -> Option<PublishCommand> {
    loop {
        if held.is_none() {
            *held = Some(queue.recv().await?);
        }
        let command = held.as_mut()?;
        if !awaiting_ack || !command.raw.is_guarded() {
            return held.take();
        }
        command.result.closed().await;
        *held = None;
    }
}

/// Publish attempts that are waiting for the relay acknowledgement, keyed by event id.
type PendingWaiters =
    std::collections::HashMap<String, Vec<tokio::sync::oneshot::Sender<ChannelResult<()>>>>;

/// Fail every publish attempt that the relay has not acknowledged.
///
/// A dropped connection leaves the outcome of those attempts unknown, so the
/// callers have to learn about it instead of waiting for their own timeout.
fn fail_pending_waits(pending: &mut PendingWaiters, reason: &str) {
    for (_, waiters) in pending.drain() {
        for waiter in waiters {
            let _ = waiter.send(Err(ChannelError::SendFailed(format!(
                "{reason}; delivery unknown"
            ))));
        }
    }
}

fn verify_event(event: &super::types::NostrEvent) -> Result<(), String> {
    use k256::schnorr::{Signature, VerifyingKey};

    let expected_id = super::protocol::compute_event_id(
        &event.pubkey,
        event.created_at,
        event.kind,
        &event.tags,
        &event.content,
    );
    if expected_id != event.id {
        return Err("event id does not match canonical hash".into());
    }
    let pubkey = hex::decode(&event.pubkey).map_err(|e| e.to_string())?;
    let id = hex::decode(&event.id).map_err(|e| e.to_string())?;
    let sig = hex::decode(&event.sig).map_err(|e| e.to_string())?;
    let key = VerifyingKey::from_slice(&pubkey).map_err(|e| e.to_string())?;
    let signature = Signature::try_from(sig.as_slice()).map_err(|e| e.to_string())?;
    // NIP-01 signs the event hash itself, not a second SHA-256 hash of it.
    key.verify_raw(&id, &signature).map_err(|e| e.to_string())
}

use super::protocol::{
    build_close_message, build_subscription, convert_event_to_inbound, parse_relay_message,
};
use super::types::RelayMessage;

/// Nostr protocol operations helper.
///
/// Provides methods for running the relay WebSocket connection loop,
/// event publishing, and subscription management.
pub struct NostrMessageOps;

impl NostrMessageOps {
    /// Run the Nostr relay WebSocket loop with reconnection.
    ///
    /// This function:
    /// 1. Connects to the first relay via WebSocket (tokio-tungstenite)
    /// 2. Sends a REQ subscription for configured event kinds
    /// 3. Reads relay messages in a select! loop
    /// 4. For EVENT messages: parses, filters by `allowed_pubkeys`, converts to `InboundMessage`
    /// 5. Handles EOSE (end of stored events) and NOTICE messages
    /// 6. Sends CLOSE on shutdown
    /// 7. Reconnects with exponential backoff on disconnection
    pub async fn run_relay_loop(
        config: super::super::config::NostrConfig,
        own_pubkey: String,
        channel_id: ChannelId,
        inbound_tx: InboundMessageSender,
        mut write_cmd_rx: tokio::sync::mpsc::Receiver<PublishCommand>,
        mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) {
        use futures_util::{SinkExt, StreamExt};
        use std::time::Duration;

        let initial_backoff = Duration::from_secs(1);
        let max_backoff = Duration::from_secs(60);
        let mut backoff = initial_backoff;
        // Only the unsubmitted queue head survives a relay reconnect.
        let mut held = None;

        let sub_id = format!("aleph-{}", own_pubkey.get(..8).unwrap_or(&own_pubkey));

        // Kind 4 is a NIP-04 *encrypted* DM and this channel has no decryption:
        // subscribing to it would only deliver ciphertext, so drop it once here
        // instead of on every reconnect.
        let mut kinds = config.subscription_kinds.clone();
        if kinds.contains(&4) {
            tracing::warn!(
                "Nostr kind 4 (NIP-04 encrypted DM) is not subscribed: this channel has no \
                 decryption, so kind-4 events would only ever be ciphertext"
            );
            kinds.retain(|kind| *kind != 4);
        }

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            // Connect to the first relay
            let relay_url = &config.relays[0];
            tracing::info!("Connecting to Nostr relay at {relay_url}...");

            let ws_result = tokio_tungstenite::connect_async(relay_url).await;
            let ws_stream = match ws_result {
                Ok((stream, _)) => stream,
                Err(e) => {
                    tracing::warn!("Nostr relay connection failed: {e}, retrying in {backoff:?}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(max_backoff);
                    continue;
                }
            };

            backoff = initial_backoff;
            tracing::info!("Nostr relay connected to {relay_url}");

            let (mut ws_tx, mut ws_rx) = ws_stream.split();

            // Send subscription request
            let sub_msg = build_subscription(&sub_id, &own_pubkey, &kinds);
            if let Err(e) = ws_tx
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    sub_msg.into(),
                ))
                .await
            {
                tracing::warn!("Nostr subscription send failed: {e}");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(max_backoff);
                continue;
            }

            tracing::info!("Nostr subscribed with id={sub_id}, kinds={kinds:?}");

            // Dropping a connection fails all of its unconfirmed attempts.
            let mut pending: PendingWaiters = std::collections::HashMap::new();
            let mut expiry_tick = tokio::time::interval(Duration::from_secs(1));

            // Inner message loop
            let should_reconnect = 'inner: loop {
                let msg = tokio::select! {
                    msg = ws_rx.next() => msg,
                    Some(mut cmd) = next_publish(&mut write_cmd_rx, &mut held, !pending.is_empty()) => {
                        if cmd.result.is_closed() {
                            continue;
                        }
                        use crate::gateway::interfaces::queued_write::Outcome;
                        let mut submitted = false;
                        let write = cmd.raw.run(&mut cmd.result, |raw| async {
                            ws_tx.feed(tokio_tungstenite::tungstenite::Message::Text(raw.into())).await?;
                            submitted = true;
                            ws_tx.flush().await
                        }).await;
                        let error = match write {
                            Outcome::Skipped => continue,
                            Outcome::Interrupted if !submitted => continue,
                            Outcome::Interrupted => Some("interrupted".to_owned()),
                            Outcome::Finished(result) => result.err().map(|e| e.to_string()),
                        };
                        if let Some(e) = error {
                            let _ = cmd.result.send(Err(ChannelError::SendFailed(format!(
                                "Nostr write failed; delivery unknown: {e}"
                            ))));
                            fail_pending_waits(
                                &mut pending,
                                "Nostr relay connection lost before the event was acknowledged",
                            );
                            break 'inner true;
                        }
                        pending.entry(cmd.event_id).or_default().push(cmd.result);
                        continue;
                    }
                    _ = expiry_tick.tick() => {
                        pending.retain(|_, waiters| {
                            waiters.retain(|waiter| !waiter.is_closed());
                            !waiters.is_empty()
                        });
                        continue;
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            tracing::info!("Nostr channel shutting down");
                            // Send CLOSE for our subscription
                            let close_msg = build_close_message(&sub_id);
                            let _ = ws_tx
                                .send(tokio_tungstenite::tungstenite::Message::Text(close_msg.into()))
                                .await;
                            let _ = ws_tx.close().await;
                            fail_pending_waits(
                                &mut pending,
                                "Nostr channel shut down before the event was acknowledged",
                            );
                            return;
                        }
                        continue;
                    }
                };

                let msg = match msg {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => {
                        tracing::warn!("Nostr WebSocket error: {e}");
                        break 'inner true;
                    }
                    None => {
                        tracing::info!("Nostr WebSocket closed");
                        break 'inner true;
                    }
                };

                let text = match msg {
                    tokio_tungstenite::tungstenite::Message::Text(t) => t,
                    tokio_tungstenite::tungstenite::Message::Close(_) => {
                        tracing::info!("Nostr WebSocket closed by relay");
                        break 'inner true;
                    }
                    _ => continue,
                };

                // Parse relay message
                let relay_msg = match parse_relay_message(&text) {
                    Some(m) => m,
                    None => {
                        tracing::debug!(
                            "Nostr: unrecognized relay message: {}",
                            text.get(..100).unwrap_or(&text)
                        );
                        continue;
                    }
                };

                match relay_msg {
                    RelayMessage::Event {
                        subscription_id: _,
                        event,
                    } => {
                        if let Err(e) = verify_event(&event) {
                            tracing::debug!(
                                "Nostr: dropping event with invalid signature (id={}, error={:?})",
                                event.id.get(..16).unwrap_or(&event.id),
                                e
                            );
                            continue;
                        }

                        // Filter by allowed pubkeys
                        if !config.is_pubkey_allowed(&event.pubkey) {
                            tracing::debug!(
                                "Nostr: ignoring event from non-allowed pubkey {}",
                                event.pubkey.get(..16).unwrap_or(&event.pubkey)
                            );
                            continue;
                        }

                        if let Some(inbound) =
                            convert_event_to_inbound(&event, &channel_id, &own_pubkey)
                        {
                            tracing::debug!(
                                "Nostr event kind={} from {}: {}",
                                event.kind,
                                event.pubkey.get(..16).unwrap_or(&event.pubkey),
                                inbound.text.get(..50).unwrap_or(&inbound.text)
                            );
                            if inbound_tx.send(inbound).is_err() {
                                tracing::error!("Nostr: inbound channel closed");
                                return;
                            }
                        }
                    }
                    RelayMessage::Eose { subscription_id } => {
                        tracing::debug!(
                            "Nostr: end of stored events for subscription {subscription_id}"
                        );
                    }
                    RelayMessage::Ok {
                        event_id,
                        accepted,
                        message,
                    } => {
                        if let Some(waiters) = pending.remove(&event_id) {
                            for waiter in waiters {
                                let result = if accepted {
                                    Ok(())
                                } else {
                                    Err(ChannelError::SendFailed(format!(
                                        "Nostr relay rejected event {event_id}: {message}"
                                    )))
                                };
                                let _ = waiter.send(result);
                            }
                        }
                    }
                    RelayMessage::Notice { message } => {
                        tracing::info!("Nostr relay notice: {message}");
                    }
                }
            };

            fail_pending_waits(
                &mut pending,
                "Nostr relay connection dropped before the event was acknowledged",
            );
            if !should_reconnect || *shutdown_rx.borrow() {
                break;
            }

            tracing::warn!("Nostr: reconnecting in {backoff:?}");
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(max_backoff);
        }

        tracing::info!("Nostr relay loop stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::global_bus::{DeliveryGuard, LiveDelivery};
    use crate::gateway::interfaces::queued_write::QueuedWrite;
    struct Allowed;
    impl DeliveryGuard for Allowed {
        fn submit(&self, write: Box<dyn FnOnce() + '_>) {
            write()
        }
    }

    #[tokio::test]
    async fn shell_queue_keeps_a_relay_ack_live_before_a_guarded_frame() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let mut held = None;
        for cancel in [true, false] {
            let (result, reply) = tokio::sync::oneshot::channel();
            let raw = LiveDelivery::new(std::sync::Arc::new(Allowed))
                .run(async { QueuedWrite::new("guarded".into()) })
                .await
                .unwrap();
            tx.try_send(PublishCommand {
                event_id: "guarded".into(),
                raw,
                result,
            })
            .unwrap();
            let (result, _ordinary) = tokio::sync::oneshot::channel();
            tx.try_send(PublishCommand {
                event_id: "ordinary".into(),
                raw: QueuedWrite::new("ordinary".into()),
                result,
            })
            .unwrap();
            std::future::poll_fn(|cx| {
                use std::future::Future;
                let next = next_publish(&mut rx, &mut held, true);
                assert!(std::pin::pin!(next).poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            if cancel {
                drop(reply);
            } else {
                assert_eq!(
                    next_publish(&mut rx, &mut held, false)
                        .await
                        .unwrap()
                        .event_id,
                    "guarded"
                );
            }
            assert_eq!(
                next_publish(&mut rx, &mut held, true)
                    .await
                    .unwrap()
                    .event_id,
                "ordinary"
            );
        }
    }

    #[tokio::test]
    async fn shell_queue_reconnect_keeps_only_the_unsubmitted_relay_head() {
        for revoke in [false, true] {
            reconnect(revoke).await;
        }
    }

    async fn reconnect(revoke: bool) {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Revoked(AtomicBool);
        impl DeliveryGuard for Revoked {
            fn submit(&self, write: Box<dyn FnOnce() + '_>) {
                if !self.0.load(Ordering::Acquire) {
                    write()
                }
            }
        }
        use futures_util::{SinkExt, StreamExt};
        use tokio::sync::{mpsc, oneshot, watch};
        use tokio_tungstenite::tungstenite::Message;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = super::super::super::config::NostrConfig {
                relays: vec![format!("ws://{}", listener.local_addr().unwrap())],
                ..Default::default()
            };
            let (tx, rx) = mpsc::channel(1);
            let (stop, stopped) = watch::channel(false);
            let task = tokio::spawn(NostrMessageOps::run_relay_loop(
                config,
                "test".into(),
                ChannelId::new("nostr"),
                tokio::sync::broadcast::channel(1).0.into(),
                rx,
                stopped,
            ));
            let connect = || async {
                let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                assert!(ws
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .to_text()
                    .unwrap()
                    .contains("REQ"));
                ws
            };
            let mut first = connect().await;
            let (result, submitted) = oneshot::channel();
            tx.send(PublishCommand {
                event_id: "A".into(),
                raw: QueuedWrite::new("A".into()),
                result,
            })
            .await
            .unwrap();
            assert_eq!(first.next().await.unwrap().unwrap().to_text().unwrap(), "A");
            let (result, mut waiting) = oneshot::channel();
            let guard = std::sync::Arc::new(Revoked(AtomicBool::new(false)));
            let raw = LiveDelivery::new(guard.clone())
                .run(async { QueuedWrite::new("B".into()) })
                .await
                .unwrap();
            tx.send(PublishCommand {
                event_id: "B".into(),
                raw,
                result,
            })
            .await
            .unwrap();
            // A free slot proves the relay took B out of the capacity-one queue.
            drop(tx.reserve().await.unwrap());
            first.close(None).await.unwrap();
            assert!(submitted.await.unwrap().is_err());
            guard.0.store(revoke, Ordering::Release);
            let mut second = connect().await;
            let mut revoked = None;
            let expected = if revoke {
                let (result, ordinary) = oneshot::channel();
                tx.send(PublishCommand {
                    event_id: "C".into(),
                    raw: QueuedWrite::new("C".into()),
                    result,
                })
                .await
                .unwrap();
                revoked = Some(waiting);
                waiting = ordinary;
                "C"
            } else {
                "B"
            };
            assert!(matches!(
                waiting.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            assert_eq!(
                second.next().await.unwrap().unwrap().to_text().unwrap(),
                expected
            );
            if let Some(revoked) = revoked {
                assert!(revoked.await.is_err());
            }
            second
                .send(Message::Text(
                    format!(r#"["OK","{expected}",true,""]"#).into(),
                ))
                .await
                .unwrap();
            waiting.await.unwrap().unwrap();
            stop.send(true).unwrap();
            task.await.unwrap();
        })
        .await
        .unwrap();
    }

    /// A dropped relay connection must fail the pending publish attempts
    /// instead of leaving the callers waiting for their own timeout.
    #[test]
    fn a_dropped_relay_connection_fails_the_pending_publish_attempts() {
        let (tx1, mut rx1) = tokio::sync::oneshot::channel();
        let (tx2, mut rx2) = tokio::sync::oneshot::channel();
        let mut pending: PendingWaiters = PendingWaiters::new();
        pending.entry("event-1".to_string()).or_default().push(tx1);
        pending.entry("event-1".to_string()).or_default().push(tx2);

        fail_pending_waits(&mut pending, "relay dropped");

        assert!(
            pending.is_empty(),
            "the failed attempts must not stay pending"
        );
        assert!(
            rx1.try_recv().expect("the waiter must be settled").is_err(),
            "a lost delivery is not a success"
        );
        assert!(
            rx2.try_recv().expect("the waiter must be settled").is_err(),
            "a lost delivery is not a success"
        );
    }
}
