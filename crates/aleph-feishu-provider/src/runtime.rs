use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use aleph_feishu_provider_ipc::config::{
    FeishuActivation, FeishuConfigShape, GroupPolicy, GroupSessionScope, TransportShape,
};
use aleph_feishu_provider_ipc::{
    Admission, CoreReply, Duplex, FeishuSend, FrameBody, Health, ProviderNotice, ProviderRequest,
    DELIVERY_TIMEOUT,
};
use aleph_slot_api::channel::{
    ChannelId, ConversationId, InboundMessage, MessageId, MessageMeta, UserId,
};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    routing::post,
    Json, Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde_json::{json, Value};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    gateway::{
        crypto, events,
        types::{ChatType, FeishuEvent},
    },
    rest::Rest,
    websocket,
};

pub struct ProviderIngress(pub Arc<Duplex>);

impl ProviderIngress {
    async fn admit(&self, message: InboundMessage) -> Admission {
        match self
            .0
            .call(
                FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(Box::new(message))),
                Instant::now() + DELIVERY_TIMEOUT,
            )
            .await
        {
            Ok(FrameBody::CoreReply(CoreReply::Admission(admission))) => admission,
            _ => Admission::Retry,
        }
    }
}

pub struct FeishuRuntime {
    pub state: Arc<StateData>,
    cancel: CancellationToken,
    worker: JoinHandle<()>,
}

pub struct StateData {
    pub config: FeishuActivation,
    pub ingress: ProviderIngress,
    pub rest: Rest,
    bot_open_id: String,
    receipts: tokio::sync::Semaphore,
    cancel: CancellationToken,
    profiles: Mutex<HashMap<String, (Option<String>, Instant)>>,
}

pub struct Prepared {
    config: FeishuActivation,
    rest: Rest,
    bot_open_id: String,
    transport: Transport,
}

enum Transport {
    Webhook(TcpListener, String),
    WebSocket(Box<websocket::Session>),
}

impl FeishuRuntime {
    pub async fn prepare(
        shape: FeishuConfigShape,
        config: FeishuActivation,
    ) -> std::io::Result<Prepared> {
        let rest = Rest::new(&shape.endpoint).ok_or_else(start_error)?;
        let lookup = async {
            tokio::time::timeout(Duration::from_secs(2), rest.bot_open_id(&config))
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let start_transport = async {
            match shape.transport {
                TransportShape::Webhook { host, port, path } => {
                    let listener = TcpListener::bind((host.as_str(), port))
                        .await
                        .map_err(|_| start_error())?;
                    Ok(Transport::Webhook(listener, path))
                }
                TransportShape::WebSocket => websocket::Session::connect(&rest, &config)
                    .await
                    .map(Box::new)
                    .map(Transport::WebSocket)
                    .ok_or_else(start_error),
            }
        };
        let (transport, bot_open_id) =
            tokio::try_join!(start_transport, async { Ok(lookup.await) })?;
        Ok(Prepared {
            config,
            rest,
            bot_open_id,
            transport,
        })
    }

    pub fn activate(prepared: Prepared, ingress: ProviderIngress) -> Self {
        let Prepared {
            config,
            rest,
            bot_open_id,
            transport,
        } = prepared;
        let cancel = CancellationToken::new();
        let state = Arc::new(StateData {
            config,
            ingress,
            rest,
            bot_open_id,
            receipts: tokio::sync::Semaphore::new(16),
            cancel: cancel.clone(),
            profiles: Mutex::new(HashMap::new()),
        });
        let shutdown = cancel.clone();
        let worker_state = state.clone();
        let worker = tokio::spawn(async move {
            match transport {
                Transport::Webhook(listener, path) => {
                    serve_webhook(listener, path, worker_state, shutdown).await
                }
                Transport::WebSocket(session) => {
                    websocket::run(*session, worker_state, shutdown).await
                }
            }
        });
        Self {
            state,
            cancel,
            worker,
        }
    }

    pub async fn stop(&mut self, deadline: tokio::time::Instant) -> bool {
        self.cancel.cancel();
        match tokio::time::timeout_at(deadline, &mut self.worker).await {
            Ok(result) => result.is_ok(),
            Err(_) => {
                self.worker.abort();
                false
            }
        }
    }
}

fn start_error() -> std::io::Error {
    std::io::Error::other("Feishu transport activation failed")
}

impl StateData {
    pub fn health(&self, health: Health) {
        let _ = self
            .ingress
            .0
            .publish_health(ProviderNotice::Health(health));
    }

    pub async fn send(&self, send: FeishuSend) -> aleph_feishu_provider_ipc::Effect {
        self.rest.send(&self.config, send).await
    }

    pub async fn accept(&self, raw: &str) -> Result<(), StatusCode> {
        let envelope: Value = serde_json::from_str(raw).map_err(|_| StatusCode::BAD_REQUEST)?;
        let event_type = envelope
            .pointer("/header/event_type")
            .and_then(Value::as_str)
            .or_else(|| {
                (envelope.get("type").and_then(Value::as_str) == Some("event_callback"))
                    .then(|| envelope.pointer("/event/type").and_then(Value::as_str))
                    .flatten()
            })
            .filter(|kind| !kind.is_empty())
            .ok_or(StatusCode::BAD_REQUEST)?;
        let event = events::parse_ws_frame(raw).map_err(|_| StatusCode::BAD_REQUEST)?;
        match (&event, event_type) {
            (
                Some(FeishuEvent::MessageReceive {
                    message_id,
                    chat_id,
                    sender_id,
                    ..
                }),
                "im.message.receive_v1",
            ) if !message_id.is_empty() && !chat_id.is_empty() && !sender_id.is_empty() => {}
            (Some(FeishuEvent::BotMenu { .. }), "application.bot.menu_v6") => {}
            (_, "im.message.receive_v1" | "application.bot.menu_v6") => {
                return Err(StatusCode::BAD_REQUEST)
            }
            _ => return Ok(()),
        };
        let Some(mut message) = event.and_then(|event| self.map(event)) else {
            return Ok(());
        };
        let _permit = self
            .receipts
            .try_acquire()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let admit = async {
            if message.sender_name.is_none() {
                message.sender_name = self.profile(message.sender_id.as_str()).await;
            }
            self.ingress.admit(message).await
        };
        let admission = tokio::select! {
            _ = self.cancel.cancelled() => Admission::Retry,
            admission = admit => admission,
        };
        match admission {
            Admission::Accepted | Admission::Duplicate => Ok(()),
            Admission::Retry => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    }

    async fn profile(&self, sender: &str) -> Option<String> {
        let ttl = Duration::from_secs(3600);
        if let Some((name, _)) = self
            .profiles
            .lock()
            .ok()?
            .get(sender)
            .filter(|(_, time)| time.elapsed() < ttl)
        {
            return name.clone();
        }
        let name = tokio::time::timeout(
            Duration::from_secs(1),
            self.rest.profile_name(&self.config, sender),
        )
        .await
        .ok()
        .flatten();
        let mut profiles = self.profiles.lock().ok()?;
        if profiles.len() >= 500 {
            profiles.retain(|_, (_, time)| time.elapsed() < ttl);
        }
        if profiles.len() < 500 {
            profiles.insert(sender.to_owned(), (name.clone(), Instant::now()));
        }
        name
    }

    fn map(&self, event: FeishuEvent) -> Option<InboundMessage> {
        let config = &self.config.inbound;
        let raw = serde_json::to_value(&event).ok();
        let (id, conversation, sender, sender_name, text, parent, is_group, mentioned) = match event
        {
            FeishuEvent::MessageReceive {
                message_id,
                chat_id,
                chat_type,
                sender_id,
                sender_name,
                message_type,
                content,
                mut mentions,
                parent_id,
                root_id,
            } => {
                let group = chat_type == ChatType::Group;
                if !self.bot_open_id.is_empty() {
                    events::mark_bot_mentions(&mut mentions, &self.bot_open_id);
                }
                let mentioned =
                    !self.bot_open_id.is_empty() && mentions.iter().any(|mention| mention.is_bot);
                if group {
                    let allowed = match &config.group_policy {
                        GroupPolicy::Open => true,
                        GroupPolicy::Allowlist(chats) => {
                            chats.iter().any(|chat| chat == "*" || chat == &chat_id)
                        }
                        GroupPolicy::Disabled => false,
                    };
                    if !allowed || (config.require_mention && !mentioned) {
                        return None;
                    }
                } else if !config.dm_allowed {
                    return None;
                }
                let conversation = match (group, config.group_session_scope) {
                    (true, GroupSessionScope::User) => format!("{chat_id}:{sender_id}"),
                    (true, GroupSessionScope::Thread) if root_id.is_some() => {
                        format!("{chat_id}:{}", root_id.as_deref()?)
                    }
                    _ => chat_id,
                };
                let text = match message_type.as_str() {
                    "text" => events::extract_text_content(&content, &mentions).unwrap_or_default(),
                    "post" => events::parse_post_content(&content),
                    "file" => serde_json::from_str::<Value>(&content)
                        .ok()
                        .and_then(|v| v["file_name"].as_str().map(str::to_string))
                        .unwrap_or_else(|| "[File]".into()),
                    "image" => "[Image]".into(),
                    "audio" => "[Audio]".into(),
                    "video" => "[Video]".into(),
                    "sticker" => "[Sticker]".into(),
                    "merge_forward" => serde_json::from_str::<Value>(&content)
                        .ok()
                        .and_then(|v| v["title"].as_str().map(str::to_owned))
                        .unwrap_or_else(|| "[Forwarded Messages]".into()),
                    _ => format!("[{message_type} message]"),
                };
                (
                    message_id,
                    conversation,
                    sender_id,
                    sender_name,
                    text,
                    parent_id,
                    group,
                    mentioned,
                )
            }
            FeishuEvent::BotMenu {
                event_key,
                operator_id,
                operator_name,
                timestamp,
            } if config.dm_allowed => (
                format!("menu:{operator_id}:{timestamp}"),
                format!("dm:{operator_id}"),
                operator_id,
                operator_name,
                format!("[Menu] {event_key}"),
                None,
                false,
                false,
            ),
            _ => return None,
        };
        Some(InboundMessage {
            id: MessageId::new(id),
            channel_id: ChannelId::new(&config.channel_id),
            conversation_id: ConversationId::new(conversation),
            sender_id: UserId::new(sender),
            sender_name,
            text,
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: parent.map(MessageId::new),
            is_group,
            raw,
            metadata: if mentioned {
                vec![MessageMeta::AppMention]
            } else {
                vec![]
            },
        })
    }
}

async fn serve_webhook(
    listener: TcpListener,
    path: String,
    state: Arc<StateData>,
    cancel: CancellationToken,
) {
    let callback = move |uri: Uri, state, headers, body| {
        let matches = uri.path() == path;
        async move {
            if !matches {
                return Err(StatusCode::NOT_FOUND);
            }
            webhook(state, headers, body).await
        }
    };
    let app = Router::new()
        .fallback(post(callback))
        .with_state(state.clone());
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            result = listener.accept(), if connections.len() < 64 => {
                let Ok((stream, _)) = result else { state.health(Health::Degraded); break; };
                let service = TowerToHyperService::new(app.clone());
                connections.spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service).await;
                });
            }
        }
    }
    drop(listener);
    connections.shutdown().await;
}

async fn webhook(
    State(state): State<Arc<StateData>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    let (payload, value) = authenticate_webhook(&state.config, &headers, &body)?;
    if let Some(challenge) = value.get("challenge").and_then(Value::as_str) {
        return Ok(Json(json!({"challenge":challenge})));
    }
    state.accept(&payload).await?;
    Ok(Json(json!({"status":"ok"})))
}

fn authenticate_webhook(
    config: &FeishuActivation,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(String, Value), StatusCode> {
    let body = std::str::from_utf8(body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let outer: Value = serde_json::from_str(body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let payload = if let Some(key) = &config.encrypt_key {
        let header = |name| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .ok_or(StatusCode::UNAUTHORIZED)
        };
        let ts = header("x-lark-request-timestamp")?;
        let nonce = header("x-lark-request-nonce")?;
        let signature = header("x-lark-signature")?;
        let now = chrono::Utc::now().timestamp();
        if !ts.parse::<i64>().is_ok_and(|ts| ts.abs_diff(now) <= 300)
            || !crypto::verify_signature(key, ts, nonce, body, signature)
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let encrypted = outer
            .get("encrypt")
            .and_then(Value::as_str)
            .ok_or(StatusCode::UNAUTHORIZED)?;
        crypto::decrypt_event(key, encrypted).map_err(|_| StatusCode::BAD_REQUEST)?
    } else {
        body.to_owned()
    };
    let value: Value = serde_json::from_str(&payload).map_err(|_| StatusCode::BAD_REQUEST)?;
    let received = value
        .get("token")
        .or_else(|| value.pointer("/header/token"))
        .and_then(Value::as_str);
    let valid = config
        .verification_token
        .as_deref()
        .zip(received)
        .is_some_and(|(expected, received)| {
            use subtle::ConstantTimeEq;
            bool::from(expected.as_bytes().ct_eq(received.as_bytes()))
        });
    if !valid {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok((payload, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn signed_webhook_rejects_stale_timestamp() {
        let config = FeishuActivation {
            app_id: "fixture-app".into(),
            app_secret: "fixture-secret".into(),
            verification_token: Some("fixture-token".into()),
            encrypt_key: Some("fixture-key".into()),
            inbound: Default::default(),
            staging_root: None,
            render_mode: Default::default(),
            streaming: true,
            typing_indicator: true,
        };
        let (mut headers, body) = crypto::test_support::signed_event(
            "fixture-key",
            r#"{"token":"fixture-token","challenge":"fixture-challenge"}"#,
        );
        assert!(authenticate_webhook(&config, &headers, body.as_bytes()).is_ok());
        let timestamp = (chrono::Utc::now().timestamp() - 301).to_string();
        let nonce = headers["x-lark-request-nonce"].to_str().unwrap();
        let signature = hex::encode(Sha256::digest(format!(
            "{timestamp}{nonce}fixture-key{body}"
        )));
        headers.insert("x-lark-request-timestamp", timestamp.parse().unwrap());
        headers.insert("x-lark-signature", signature.parse().unwrap());
        assert_eq!(
            authenticate_webhook(&config, &headers, body.as_bytes()).unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
    }
}
