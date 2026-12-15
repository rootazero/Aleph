use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
use serde_json::Value;

use crate::event::global_bus::{DeliveryGuard, LiveDelivery};

use super::*;

struct Source {
    allowed: AtomicBool,
}

impl DeliveryGuard for Source {
    fn submit(&self, send: Box<dyn FnOnce() + '_>) {
        if self.allowed.load(Ordering::Acquire) {
            send();
        }
    }
}

#[derive(Clone, Copy)]
enum FirstReceipt {
    Success,
    Unreadable,
    Redirect,
    RevokedBeforeReply,
}

async fn send_to_loopback(
    guarded: bool,
    first_receipt: FirstReceipt,
) -> (Option<ChannelResult<SendResult>>, Vec<String>) {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let server_writes = writes.clone();
    let source = Arc::new(Source {
        allowed: AtomicBool::new(true),
    });
    let server_source = source.clone();
    let app = Router::new().route(
        &format!("/{}", types::EP_SEND_MESSAGE),
        post(move |Json(body): Json<Value>| async move {
            let text = body["msg"]["item_list"][0]["text_item"]["text"]
                .as_str()
                .unwrap();
            let mut writes = server_writes.lock().unwrap();
            writes.push(text.to_owned());
            if writes.len() == 1 {
                match first_receipt {
                    FirstReceipt::Success => {}
                    FirstReceipt::Unreadable => return (StatusCode::OK, "{").into_response(),
                    FirstReceipt::Redirect => {
                        return (
                            StatusCode::TEMPORARY_REDIRECT,
                            [("location", format!("/{}", types::EP_SEND_MESSAGE))],
                            r#"{"ret":0}"#,
                        )
                            .into_response()
                    }
                    FirstReceipt::RevokedBeforeReply => {
                        server_source.allowed.store(false, Ordering::Release);
                    }
                }
            }
            (StatusCode::OK, r#"{"ret":0}"#).into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = WeChatConfig {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        split_multiline_messages: true,
        send_chunk_delay_seconds: 0.0,
        send_chunk_retries: 1,
        ..Default::default()
    };
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let temp = tempfile::tempdir().unwrap();
    let mut channel = WeChatChannel::new("wechat-loopback", config.clone());
    channel.runtime = Some(Arc::new(runtime::WeChatRuntime::new(
        config,
        auth::ContextTokenStore::new(temp.path().to_str().unwrap()),
        channel.info.id.clone(),
    )));
    let send = channel.send(OutboundMessage::text("loopback-recipient", "first\nsecond"));
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        if guarded {
            LiveDelivery::new(source).run(send).await
        } else {
            Some(send.await)
        }
    })
    .await;
    server.abort();
    let writes = writes.lock().unwrap().clone();
    (result.unwrap(), writes)
}

#[tokio::test]
async fn guarded_send_stops_after_unreadable_receipt() {
    let (result, writes) = send_to_loopback(true, FirstReceipt::Unreadable).await;
    assert_eq!(writes, ["first"]);
    assert!(matches!(
        result,
        Some(Err(ChannelError::DeliveryIndeterminate))
    ));
}

#[tokio::test]
async fn guarded_send_never_reposts_a_redirect_or_trusts_its_body() {
    let (result, writes) = send_to_loopback(true, FirstReceipt::Redirect).await;
    assert_eq!(writes, ["first"]);
    assert!(matches!(
        result,
        Some(Err(ChannelError::DeliveryIndeterminate))
    ));
}

#[tokio::test]
async fn ordinary_send_retries_after_unreadable_receipt() {
    let (result, writes) = send_to_loopback(false, FirstReceipt::Unreadable).await;
    assert_eq!(writes, ["first", "first", "second"]);
    assert!(result.unwrap().is_ok());
}

#[tokio::test]
async fn guarded_send_continues_after_successful_receipt() {
    let (result, writes) = send_to_loopback(true, FirstReceipt::Success).await;
    assert_eq!(writes, ["first", "second"]);
    assert!(result.unwrap().is_ok());
}

#[tokio::test]
async fn guarded_send_stops_after_source_revoked_during_http_receipt() {
    let (result, writes) = send_to_loopback(true, FirstReceipt::RevokedBeforeReply).await;
    assert_eq!(writes, ["first"]);
    assert!(result.is_none());
}
