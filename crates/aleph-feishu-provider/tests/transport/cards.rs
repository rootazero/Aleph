use super::*;
use aleph_feishu_provider_ipc::{
    BoundReplyTargetWire, StreamCleanupOutcomeWire as Cleanup, StreamSettlementWire,
    StreamTextOutcomeWire as Text,
};
use axum::http::Method;

const CREATE: &str = "/open-apis/cardkit/v1/cards";

#[derive(Default)]
pub(super) struct CardFixture {
    mode: AtomicUsize,
    creates: AtomicUsize,
    entered: Notify,
    release: Notify,
    terminal_entered: Notify,
    terminal_release: Notify,
    latest_seen: Notify,
}

pub(super) async fn effect(
    State(state): State<Arc<PlatformState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-tenant");
    let card = &state.card_fixture;
    let path = uri.path();
    state
        .effects
        .lock()
        .await
        .push((path.into(), body.to_vec()));
    let mode = card.mode.load(SeqCst);
    if path == CREATE {
        assert_eq!(method, Method::POST);
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["type"], "card_json");
        let card_body: Value = serde_json::from_str(body["data"].as_str().unwrap()).unwrap();
        assert_eq!(card_body["schema"], "2.0");
        assert_eq!(card_body["config"]["streaming_mode"], true);
        assert_eq!(card_body["body"]["elements"][0]["element_id"], "content");
        let id = card.creates.fetch_add(1, SeqCst) + 1;
        return match mode {
            1 => StatusCode::FORBIDDEN.into_response(),
            2 => lost(),
            _ => Json(json!({"code":0,"data":{"card_id":format!("card_{id}")}})).into_response(),
        };
    }
    if path.ends_with("/elements/content/content") {
        assert_eq!(method, Method::PUT);
        let body: Value = serde_json::from_slice(&body).unwrap();
        match body["content"].as_str().unwrap() {
            "held interim" => {
                card.entered.notify_one();
                card.release.notified().await;
            }
            "held terminal" => {
                card.terminal_entered.notify_one();
                card.terminal_release.notified().await;
            }
            "latest absolute snapshot" => card.latest_seen.notify_one(),
            "lost final" => return lost(),
            "rejected final" => return Json(json!({"code":20001})).into_response(),
            _ => {}
        }
    }
    if path.ends_with("/settings") {
        assert_eq!(method, Method::PATCH);
        let body: Value = serde_json::from_slice(&body).unwrap();
        let settings: Value = serde_json::from_str(body["settings"].as_str().unwrap()).unwrap();
        assert_eq!(settings["config"]["streaming_mode"], false);
        match mode {
            3 => return StatusCode::BAD_GATEWAY.into_response(),
            4 => std::future::pending::<()>().await,
            _ => {}
        }
    }
    Json(json!({"code":0,"data":{"reaction_id":"reaction_fixture"}})).into_response()
}

fn lost() -> Response {
    let interrupted = futures_util::stream::iter([
        Ok(Bytes::from_static(b"{\"code\":0,")),
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "fixture response lost",
        )),
    ]);
    axum::body::Body::from_stream(interrupted).into_response()
}

async fn call(connection: &Duplex, request: CoreRequest) -> ProviderReply {
    match connection
        .call(FrameBody::CoreRequest(request), Instant::now() + LIMIT)
        .await
        .unwrap()
    {
        FrameBody::ProviderReply(reply) => reply,
        _ => panic!("provider reply expected"),
    }
}

async fn open(connection: &Duplex, name: &str) -> StreamId {
    let stream = StreamId(name.into());
    let target = BoundReplyTargetWire {
        conversation_id: "oc_chat:session".into(),
        reply_to: Some(format!("om_{name}")),
        inbound_message_id: Some(format!("om_{name}")),
    };
    open_target(connection, stream, target).await
}

async fn open_target(
    connection: &Duplex,
    stream: StreamId,
    target: BoundReplyTargetWire,
) -> StreamId {
    assert_eq!(
        call(
            connection,
            CoreRequest::OpenStream {
                stream: stream.clone(),
                target
            }
        )
        .await,
        ProviderReply::Opened(Effect::Confirmed { message_id: None })
    );
    stream
}

async fn snapshot(connection: &Duplex, stream: &StreamId, text: &str) {
    assert_eq!(
        call(
            connection,
            CoreRequest::Snapshot {
                stream: stream.clone(),
                text: text.into()
            }
        )
        .await,
        ProviderReply::Snapshot(Effect::Confirmed { message_id: None })
    );
}

async fn settle(connection: &Duplex, stream: &StreamId, text: &str) -> StreamSettlementWire {
    match call(
        connection,
        CoreRequest::Settle {
            stream: stream.clone(),
            text: text.into(),
        },
    )
    .await
    {
        ProviderReply::Settled(outcome) => outcome,
        _ => panic!("settlement expected"),
    }
}

async fn connected(writer: ChildStdin, reader: ChildStdout) -> Duplex {
    activate(writer, reader, webhook_shape(free_callback()), None)
        .await
        .0
}

fn card_writes(effects: &[(String, Vec<u8>)], id: usize) -> Vec<(String, u64)> {
    let prefix = format!("{CREATE}/card_{id}/");
    effects
        .iter()
        .filter_map(|(path, body)| {
            let suffix = path.strip_prefix(&prefix)?;
            let body: Value = serde_json::from_slice(body).unwrap();
            Some((
                body["content"].as_str().unwrap_or(suffix).into(),
                body["sequence"].as_u64().unwrap(),
            ))
        })
        .collect()
}

#[tokio::test]
async fn feishu_card_definite_create_failure_latches_plain() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    state.card_fixture.mode.store(1, SeqCst);
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            let stream = open(&connection, "plain").await;
            assert!(state.effects.lock().await.is_empty());
            for text in ["one", "one two", "one two three"] {
                snapshot(&connection, &stream, text).await;
            }
            let result = settle(&connection, &stream, "absolute final").await;
            assert_eq!(
                result,
                StreamSettlementWire {
                    text: Text::CardAbsent,
                    cleanup: Cleanup::Complete
                }
            );
            assert!(state.visible.lock().await.is_empty());
            assert!(matches!(
                send(
                    &connection,
                    OutboundMessage::text("oc_chat:session", "absolute final")
                        .with_reply_to("om_plain"),
                    None
                )
                .await,
                Effect::Confirmed { .. }
            ));
            assert_eq!(
                settle(&connection, &stream, "duplicate").await.text,
                Text::Stale
            );
            stop(&connection).await;
            let effects = state.effects.lock().await;
            assert_eq!(effects.iter().filter(|(path, _)| path == CREATE).count(), 1);
            assert_eq!(
                effects
                    .iter()
                    .filter(|(path, _)| path.ends_with("/reply"))
                    .count(),
                1
            );
            assert_eq!(*state.visible.lock().await, ["absolute final"]);
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn feishu_card_lost_response_is_unknown() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            state.card_fixture.mode.store(2, SeqCst);
            let stream = open(&connection, "lost_create").await;
            snapshot(&connection, &stream, "draft").await;
            assert_eq!(
                settle(&connection, &stream, "final").await,
                StreamSettlementWire {
                    text: Text::UnknownOutcome,
                    cleanup: Cleanup::Failed
                }
            );
            state.card_fixture.mode.store(0, SeqCst);
            let stream = open(&connection, "lost_final").await;
            assert_eq!(
                settle(&connection, &stream, "lost final").await,
                StreamSettlementWire {
                    text: Text::UnknownOutcome,
                    cleanup: Cleanup::Complete
                }
            );
            let effects = state.effects.lock().await;
            assert_eq!(state.card_fixture.creates.load(SeqCst), 2);
            assert_eq!(
                effects
                    .iter()
                    .filter(|(path, _)| path.ends_with("/reply"))
                    .count(),
                1
            );
            assert_eq!(
                card_writes(&effects, 2),
                [("lost final".into(), 1), ("settings".into(), 2)]
            );
            drop(effects);
            assert_eq!(*state.visible.lock().await, ["interactive"]);
            connection.close_and_wait().await;
        },
        false,
    )
    .await;
}

#[tokio::test]
async fn feishu_card_final_rejection_and_cleanup_are_distinct() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            let stream = open(&connection, "reject").await;
            assert_eq!(
                settle(&connection, &stream, "rejected final").await,
                StreamSettlementWire {
                    text: Text::CardIncomplete,
                    cleanup: Cleanup::Complete
                }
            );
            state.card_fixture.mode.store(3, SeqCst);
            let stream = open(&connection, "close_fail").await;
            assert_eq!(
                settle(&connection, &stream, "confirmed final").await,
                StreamSettlementWire {
                    text: Text::CardConfirmed,
                    cleanup: Cleanup::Failed
                }
            );
            let effects = state.effects.lock().await;
            assert_eq!(
                card_writes(&effects, 1),
                [("rejected final".into(), 1), ("settings".into(), 2)]
            );
            assert_eq!(
                card_writes(&effects, 2),
                [("confirmed final".into(), 1), ("settings".into(), 2)]
            );
            assert_eq!(
                effects
                    .iter()
                    .filter(|(path, _)| path.contains("/reactions/"))
                    .count(),
                2
            );
            drop(effects);
            assert_eq!(
                call(&connection, CoreRequest::Stop).await,
                ProviderReply::Rejected
            );
            connection.close_and_wait().await;
        },
        false,
    )
    .await;
}

#[tokio::test]
async fn feishu_card_slow_stream_does_not_block_peer() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    let callback = free_callback();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let (connection, mut incoming) =
                activate(writer, reader, webhook_shape(callback), None).await;
            let slow = open(&connection, "slow").await;
            snapshot(&connection, &slow, "held interim").await;
            timeout(
                Duration::from_secs(2),
                state.card_fixture.entered.notified(),
            )
            .await
            .unwrap();
            snapshot(&connection, &slow, "obsolete").await;
            snapshot(&connection, &slow, "also obsolete").await;
            let peer = async {
                let peer = open(&connection, "peer").await;
                assert_eq!(
                    settle(&connection, &peer, "peer final").await.text,
                    Text::CardConfirmed
                );
                assert!(matches!(
                    send(
                        &connection,
                        OutboundMessage::text("oc_chat", "ordinary"),
                        None
                    )
                    .await,
                    Effect::Confirmed { .. }
                ));
                let callback_reply =
                    callback_request(callback, event("om_parallel", true), true).send();
                let admission = async {
                    admit(
                        inbound(&mut incoming, "om_parallel").await,
                        Admission::Accepted,
                    );
                };
                let (reply, ()) = tokio::join!(callback_reply, admission);
                assert_eq!(reply.unwrap().status(), StatusCode::OK);
                assert_eq!(
                    card_writes(&state.effects.lock().await[..], 1),
                    [("held interim".into(), 1)]
                );
                state.card_fixture.release.notify_one();
            };
            let settling = settle(&connection, &slow, "slow absolute final");
            let (outcome, ()) = tokio::join!(settling, async {
                timeout(Duration::from_secs(2), peer).await.unwrap()
            });
            assert_eq!(outcome.text, Text::CardConfirmed);
            stop(&connection).await;
            let effects = state.effects.lock().await;
            assert_eq!(
                card_writes(&effects, 1),
                [
                    ("held interim".into(), 1),
                    ("slow absolute final".into(), 2),
                    ("settings".into(), 3)
                ]
            );
            assert_eq!(
                card_writes(&effects, 2),
                [("peer final".into(), 1), ("settings".into(), 2)]
            );
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn feishu_card_stop_preserves_text_when_cleanup_exceeds_drain_budget() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    state.card_fixture.mode.store(4, SeqCst);
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            let stream = open(&connection, "bounded_stop").await;
            let retiring = async {
                state.card_fixture.terminal_entered.notified().await;
                let (stopped, ()) = tokio::join!(call(&connection, CoreRequest::Stop), async {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    state.card_fixture.terminal_release.notify_one();
                });
                assert_eq!(stopped, ProviderReply::Rejected);
            };
            let (settlement, ()) =
                tokio::join!(settle(&connection, &stream, "held terminal"), retiring);
            assert_eq!(
                settlement,
                StreamSettlementWire {
                    text: Text::CardConfirmed,
                    cleanup: Cleanup::Failed
                }
            );
            let effects = state.effects.lock().await;
            assert_eq!(
                card_writes(&effects, 1),
                [("held terminal".into(), 1), ("settings".into(), 2)]
            );
            assert_eq!(
                effects
                    .iter()
                    .filter(|(path, _)| path.contains("/reactions/"))
                    .count(),
                1
            );
            drop(effects);
            connection.close_and_wait().await;
        },
        false,
    )
    .await;
}

#[tokio::test]
async fn feishu_card_eof_closes_known_card_without_writing_final_text() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            let stream = open(&connection, "disconnected").await;
            snapshot(&connection, &stream, "held interim").await;
            state.card_fixture.entered.notified().await;
            connection.close_and_wait().await;
            state.card_fixture.release.notify_one();
        },
        true,
    )
    .await;
    let effects = platform.state.effects.lock().await;
    assert_eq!(
        card_writes(&effects, 1),
        [("held interim".into(), 1), ("settings".into(), 2)]
    );
    assert_eq!(
        effects
            .iter()
            .filter(|(path, _)| path.contains("/reactions/"))
            .count(),
        1
    );
}

#[tokio::test]
async fn feishu_card_snapshot_coalesces_to_the_latest_absolute_value() {
    let platform = Platform::start().await;
    let state = platform.state.clone();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let connection = connected(writer, reader).await;
            let stream = open_target(
                &connection,
                StreamId("coalescing".into()),
                BoundReplyTargetWire {
                    conversation_id: "oc_chat:scoped".into(),
                    reply_to: None,
                    inbound_message_id: Some("om_coalescing".into()),
                },
            )
            .await;
            snapshot(&connection, &stream, "held interim").await;
            state.card_fixture.entered.notified().await;
            for text in ["obsolete", "also obsolete", "latest absolute snapshot"] {
                snapshot(&connection, &stream, text).await;
            }
            let release_time = Instant::now();
            state.card_fixture.release.notify_one();
            state.card_fixture.latest_seen.notified().await;
            assert!(release_time.elapsed() >= Duration::from_millis(100));
            assert_eq!(
                settle(&connection, &stream, "absolute final").await.text,
                Text::CardConfirmed
            );
            stop(&connection).await;
            let effects = state.effects.lock().await;
            let (_, body) = effects
                .iter()
                .find(|(path, _)| path == "/open-apis/im/v1/messages?receive_id_type=chat_id")
                .unwrap();
            let envelope: Value = serde_json::from_slice(body).unwrap();
            assert_eq!(envelope["receive_id"], "oc_chat");
            assert_eq!(envelope["msg_type"], "interactive");
            let content: Value =
                serde_json::from_str(envelope["content"].as_str().unwrap()).unwrap();
            assert_eq!(content, json!({"type":"card","data":{"card_id":"card_1"}}));
            assert_eq!(
                card_writes(&effects, 1),
                [
                    ("held interim".into(), 1),
                    ("latest absolute snapshot".into(), 2),
                    ("absolute final".into(), 3),
                    ("settings".into(), 4),
                ]
            );
        },
        true,
    )
    .await;
}
